//! Điều phối toàn bộ tác vụ nền tảng LINE cá nhân kết nối TRỰC TIẾP (Pure Rust Direct):
//! - Đăng nhập QR trực tiếp tới `https://legy.line-apps.com` từ bất cứ đâu (không cần NUC).
//! - Hiển thị mã xác nhận 6 số E2EE trên DPZalo, lưu phiên cục bộ tại `<data_dir>/platforms/line/`.
//! - Đồng bộ hội thoại, tin nhắn, gửi chữ và long-poll realtime đẩy thông báo Windows `[LINE]`.

use std::io::Write as _;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{OnceLock, RwLock};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use gpui::{App, AsyncApp, Entity};

use crate::app::spawn_bg;
use crate::app::store::{AppStore, LineMediaMenuTarget, LineNotifItem, PlatformKind};
use crate::app::types::{LightboxItem, LightboxState};
use crate::system;

static LINE_CORE: OnceLock<RwLock<line_app::LineCore>> = OnceLock::new();
static LINE_POLLER_RUNNING: AtomicBool = AtomicBool::new(false);
static LINE_QR_GEN: AtomicU64 = AtomicU64::new(0);

fn log_qr_step(msg: &str) {
    let dir = line_core().line_dir.clone();
    let _ = std::fs::create_dir_all(&dir);
    let ts = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    if let Ok(mut f) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(dir.join("qr_debug.log"))
    {
        let _ = writeln!(f, "[{ts}] {msg}");
    }
}

fn line_core_lock() -> &'static RwLock<line_app::LineCore> {
    LINE_CORE.get_or_init(|| {
        let base = zalo_app::default_data_dir()
            .unwrap_or_else(|_| std::env::temp_dir().join("dpzalo"));
        let core = line_app::LineCore::open(&base).unwrap_or_else(|_| {
            line_app::LineCore::open(&std::env::temp_dir().join("dpzalo-line-fallback"))
                .expect("open fallback LineCore")
        });
        RwLock::new(core)
    })
}

pub fn line_core() -> line_app::LineCore {
    line_core_lock()
        .read()
        .expect("read LINE_CORE")
        .clone()
}

fn swap_line_core(new_core: line_app::LineCore) {
    if let Ok(mut g) = line_core_lock().write() {
        *g = new_core;
    }
}

/// Chuyển qua lại giữa nền tảng Zalo và LINE trên thanh Rail bên trái.
pub fn switch_platform(store: Entity<AppStore>, platform: PlatformKind, cx: &mut App) {
    let should_init_line = store.update(cx, |s, cx| {
        if s.active_platform == platform {
            return false;
        }
        s.active_platform = platform;
        if platform == PlatformKind::Line {
            let core = line_core();
            s.line_has_e2ee_keys = core.has_e2ee_keys();
            s.line_accounts = core.list_accounts();
            if s.line_conversations.is_empty() {
                s.line_conversations = core.db.list_conversations();
                s.line_unread_total = core.db.total_unread();
            }
            if s.line_contacts.is_empty() {
                s.line_contacts = core.list_contacts();
            }
        }
        cx.notify();
        platform == PlatformKind::Line
    });
    if should_init_line {
        line_restore_session_and_sync(store, cx);
    }
}

/// Khôi phục phiên LINE cục bộ (nếu đã đăng nhập trước đó) và đồng bộ danh sách hội thoại trực tiếp.
pub fn line_restore_session_and_sync(store: Entity<AppStore>, cx: &mut App) {
    cx.spawn(async move |cx: &mut AsyncApp| {
        let sess = spawn_bg(async move { line_core().restore_and_verify_session().await })
            .await
            .ok()
            .flatten();
        match sess {
            Some(s_line) => {
                let prof = s_line.profile.clone();
                let has_e2ee = line_core().has_e2ee_keys();
                let _ = cx.update(|cx| {
                    store.update(cx, |s, cx| {
                        s.line_bridge_online = true;
                        s.line_logged_in = true;
                        s.line_has_e2ee_keys = has_e2ee;
                        s.line_accounts = line_core().list_accounts();
                        s.line_profile = Some(prof.clone());
                        s.line_status_msg = format!("Đã kết nối trực tiếp LINE ({})", prof.name);
                        cx.notify();
                    });
                    line_sync_conversations(store.clone(), cx);
                    ensure_line_ops_poller(store.clone(), cx);
                });
            }
            None => {
                let _ = cx.update(|cx| {
                    store.update(cx, |s, cx| {
                        s.line_bridge_online = true;
                        s.line_logged_in = false;
                        s.line_status_msg =
                            "Kết nối trực tiếp máy chủ LINE · Bấm Tạo mã QR để đăng nhập".to_string();
                        cx.notify();
                    });
                });
            }
        }
    })
    .detach();
}

/// Tạo mã QR đăng nhập LINE trực tiếp từ máy chủ LINE (`legy.line-apps.com`)
/// và tự động chờ quét → xác thực thiết bị (`verifyCertificate`) → hiện mã 6 số (nếu cần) → hoàn tất đăng nhập.
pub fn line_start_qr(store: Entity<AppStore>, cx: &mut App) {
    let can_start = store.update(cx, |s, cx| {
        if s.line_qr_busy {
            return false;
        }
        s.line_qr_busy = true;
        s.line_qr_pin.clear();
        s.line_qr_png_b64 = None;
        s.line_qr_session = None;
        s.line_status_msg = "Đang kết nối trực tiếp máy chủ LINE để tạo mã QR…".to_string();
        cx.notify();
        true
    });
    if !can_start {
        return;
    }

    // Tăng thế hệ phiên QR để mọi luồng chờ quét cũ tự dừng sạch sẽ.
    let gen = LINE_QR_GEN.fetch_add(1, Ordering::AcqRel) + 1;
    log_qr_step(&format!("gen={gen} start_qr_direct"));

    cx.spawn(async move |cx: &mut AsyncApp| {
        let qr = match spawn_bg(async move { line_core().start_qr_direct().await }).await {
            Ok(Ok(q)) => q,
            Ok(Err(err)) => {
                log_qr_step(&format!("gen={gen} start_qr_direct ERR: {err}"));
                if LINE_QR_GEN.load(Ordering::Acquire) != gen {
                    return;
                }
                let _ = cx.update(|cx| {
                    store.update(cx, |s, cx| {
                        s.line_qr_busy = false;
                        s.line_status_msg = err;
                        cx.notify();
                    });
                });
                return;
            }
            Err(e) => {
                log_qr_step(&format!("gen={gen} start_qr_direct PANIC: {e}"));
                if LINE_QR_GEN.load(Ordering::Acquire) != gen {
                    return;
                }
                let _ = cx.update(|cx| {
                    store.update(cx, |s, cx| {
                        s.line_qr_busy = false;
                        s.line_status_msg = format!("Lỗi luồng tạo QR LINE: {e}");
                        cx.notify();
                    });
                });
                return;
            }
        };

        if LINE_QR_GEN.load(Ordering::Acquire) != gen {
            return;
        }
        log_qr_step(&format!(
            "gen={gen} qr_ready max_count={} interval_sec={} has_nonce={}",
            qr.max_count,
            qr.interval_sec,
            !qr.nonce.is_empty()
        ));

        let sid = qr.auth_session_id.clone();
        let _ = cx.update(|cx| {
            store.update(cx, |s, cx| {
                s.line_qr_busy = false;
                s.line_bridge_online = true;
                s.line_qr_session = Some(sid.clone());
                s.line_qr_png_b64 = Some(qr.qr_png_b64.clone());
                s.line_status_msg =
                    "Mở app LINE trên điện thoại → Quét mã QR này và bấm Đăng nhập".to_string();
                cx.notify();
            });
        });

        // 1. Chờ người dùng quét QR trên điện thoại
        let qr_wait = qr.clone();
        let scan_res = spawn_bg(async move { line_core().wait_qr_scanned(&qr_wait).await }).await;
        if LINE_QR_GEN.load(Ordering::Acquire) != gen {
            return;
        }
        if let Err(err) = match scan_res {
            Ok(r) => r,
            Err(e) => Err(e.to_string()),
        } {
            log_qr_step(&format!("gen={gen} wait_qr_scanned ERR: {err}"));
            let _ = cx.update(|cx| {
                store.update(cx, |s, cx| {
                    if s.line_qr_session.as_deref() == Some(sid.as_str()) {
                        s.line_qr_session = None;
                        s.line_qr_png_b64 = None;
                        s.line_qr_pin.clear();
                        s.line_status_msg = err;
                        cx.notify();
                    }
                });
            });
            return;
        }

        log_qr_step(&format!("gen={gen} qr_scanned OK -> verifyCertificate"));
        let _ = cx.update(|cx| {
            store.update(cx, |s, cx| {
                if s.line_qr_session.as_deref() == Some(sid.as_str()) {
                    s.line_status_msg = "Đã quét QR! Đang kiểm tra xác thực thiết bị…".to_string();
                    cx.notify();
                }
            });
        });

        // 2. Luôn gọi verifyCertificate lên máy chủ LINE (kể cả khi chưa có cert cũ)
        // để chuyển máy trạng thái sang bước createPinCode.
        let sid_cert = sid.clone();
        let cert_ok = spawn_bg(async move { line_core().try_verify_saved_cert(&sid_cert).await })
            .await
            .unwrap_or(false);
        if LINE_QR_GEN.load(Ordering::Acquire) != gen {
            return;
        }
        log_qr_step(&format!("gen={gen} verifyCertificate ok={cert_ok}"));

        if !cert_ok {
            let sid_pin = sid.clone();
            let pin_res = spawn_bg(async move { line_core().create_pin_code(&sid_pin).await }).await;
            if LINE_QR_GEN.load(Ordering::Acquire) != gen {
                return;
            }
            let pin = match pin_res {
                Ok(Ok(p)) => p,
                Ok(Err(err)) => {
                    log_qr_step(&format!("gen={gen} createPinCode ERR: {err}"));
                    let _ = cx.update(|cx| {
                        store.update(cx, |s, cx| {
                            if s.line_qr_session.as_deref() == Some(sid.as_str()) {
                                s.line_qr_session = None;
                                s.line_qr_png_b64 = None;
                                s.line_qr_pin.clear();
                                s.line_status_msg = err;
                                cx.notify();
                            }
                        });
                    });
                    return;
                }
                Err(e) => {
                    log_qr_step(&format!("gen={gen} createPinCode PANIC: {e}"));
                    let _ = cx.update(|cx| {
                        store.update(cx, |s, cx| {
                            s.line_status_msg = format!("Lỗi tạo mã xác nhận 6 số: {e}");
                            cx.notify();
                        });
                    });
                    return;
                }
            };

            log_qr_step(&format!("gen={gen} createPinCode OK (6 digits) -> wait_pin_verified"));
            let _ = cx.update(|cx| {
                store.update(cx, |s, cx| {
                    s.line_qr_pin = pin.clone();
                    s.line_status_msg = format!(
                        "Nhập mã xác nhận 6 số [{pin}] vào app LINE trên điện thoại để hoàn tất!"
                    );
                    cx.notify();
                });
            });

            let qr_pin_wait = qr.clone();
            let pin_wait_res =
                spawn_bg(async move { line_core().wait_pin_verified(&qr_pin_wait).await }).await;
            if LINE_QR_GEN.load(Ordering::Acquire) != gen {
                return;
            }
            if let Err(err) = match pin_wait_res {
                Ok(r) => r,
                Err(e) => Err(e.to_string()),
            } {
                log_qr_step(&format!("gen={gen} wait_pin_verified ERR: {err}"));
                let _ = cx.update(|cx| {
                    store.update(cx, |s, cx| {
                        if s.line_qr_session.as_deref() == Some(sid.as_str()) {
                            s.line_qr_session = None;
                            s.line_qr_png_b64 = None;
                            s.line_qr_pin.clear();
                            s.line_status_msg = err;
                            cx.notify();
                        }
                    });
                });
                return;
            }
            log_qr_step(&format!("gen={gen} wait_pin_verified OK"));
        }

        let _ = cx.update(|cx| {
            store.update(cx, |s, cx| {
                if s.line_qr_session.as_deref() == Some(sid.as_str()) {
                    s.line_status_msg = "Đang hoàn tất đăng nhập LINE…".to_string();
                    cx.notify();
                }
            });
        });

        // 3. Hoàn tất đăng nhập và nhận authToken trực tiếp
        let qr_finish = qr.clone();
        let login_res = spawn_bg(async move { line_core().finish_qr_login(&qr_finish).await }).await;
        if LINE_QR_GEN.load(Ordering::Acquire) != gen {
            return;
        }
        match login_res {
            Ok(Ok(sess)) => {
                let has_e2ee = line_core().has_e2ee_keys();
                log_qr_step(&format!("gen={gen} finish_qr_login OK has_e2ee={has_e2ee}"));
                let prof = sess.profile.clone();
                let _ = cx.update(|cx| {
                    store.update(cx, |s, cx| {
                        s.line_logged_in = true;
                        s.line_bridge_online = true;
                        s.line_has_e2ee_keys = has_e2ee;
                        s.line_profile = Some(prof);
                        s.line_qr_session = None;
                        s.line_qr_png_b64 = None;
                        s.line_qr_pin.clear();
                        s.line_status_msg = if has_e2ee {
                            "Đã đăng nhập LINE & đồng bộ khoá E2EE thành công!".to_string()
                        } else {
                            "Đã đăng nhập LINE thành công!".to_string()
                        };
                        s.show_toast(
                            if has_e2ee {
                                "Đã đăng nhập LINE & đồng bộ khoá E2EE thành công!"
                            } else {
                                "Đã đăng nhập LINE thành công!"
                            },
                            false,
                            cx,
                        );
                        cx.notify();
                    });
                    line_sync_conversations(store.clone(), cx);
                    ensure_line_ops_poller(store.clone(), cx);
                });
            }
            Ok(Err(err)) => {
                log_qr_step(&format!("gen={gen} finish_qr_login ERR: {err}"));
                let _ = cx.update(|cx| {
                    store.update(cx, |s, cx| {
                        s.line_qr_session = None;
                        s.line_qr_png_b64 = None;
                        s.line_qr_pin.clear();
                        s.line_status_msg = err;
                        cx.notify();
                    });
                });
            }
            Err(e) => {
                log_qr_step(&format!("gen={gen} finish_qr_login PANIC: {e}"));
                let _ = cx.update(|cx| {
                    store.update(cx, |s, cx| {
                        s.line_qr_session = None;
                        s.line_qr_png_b64 = None;
                        s.line_qr_pin.clear();
                        s.line_status_msg = format!("Lỗi hoàn tất đăng nhập LINE: {e}");
                        cx.notify();
                    });
                });
            }
        }
    })
    .detach();
}

/// Tải lại danh sách hội thoại LINE trực tiếp từ máy chủ LINE và lưu vào `line.db`.
pub fn line_sync_conversations(store: Entity<AppStore>, cx: &mut App) {
    cx.spawn(async move |cx: &mut AsyncApp| {
        let res = spawn_bg(async move { line_core().sync_conversations().await }).await;
        match res {
            Ok(Ok(list)) => {
                let unread = line_core().db.total_unread();
                let count = list.len();
                let avatars: Vec<(String, String)> = list
                    .iter()
                    .filter(|c| !c.avatar.is_empty())
                    .map(|c| (c.id.clone(), c.avatar.clone()))
                    .collect();
                let _ = cx.update(|cx| {
                    store.update(cx, |s, cx| {
                        s.line_conversations = list;
                        s.line_unread_total = unread;
                        s.line_status_msg = format!("Đã đồng bộ {count} hội thoại LINE");
                        cx.notify();
                    });
                    prefetch_line_avatars(store.clone(), avatars, cx);
                });
            }
            Ok(Err(err)) => {
                let _ = cx.update(|cx| {
                    store.update(cx, |s, cx| {
                        s.line_status_msg = err;
                        cx.notify();
                    });
                });
            }
            Err(_) => {}
        }
    })
    .detach();
}

/// Chọn 1 hội thoại LINE: hiện ngay tin nhắn cục bộ trong `line.db`, đồng bộ trực tiếp từ LINE
/// và tự động tải/giải mã nền hình ảnh, thumbnail video & sticker để hiển thị trực tiếp trong khung chat.
pub fn line_select_chat(store: Entity<AppStore>, chat_id: String, cx: &mut App) {
    let cached = line_core().db.messages_for(&chat_id, 60);
    line_core().db.mark_conversation_read(&chat_id);
    let unread = line_core().db.total_unread();
    let cached_for_media = cached.clone();
    store.update(cx, |s, cx| {
        s.line_active_chat = Some(chat_id.clone());
        s.line_album_open = false;
        s.line_active_album = None;
        s.line_selected_imgs.clear();
        s.line_select_img_mode = false;
        s.line_msg_menu = None;
        s.line_conv_menu = None;
        s.line_media_menu = None;
        s.line_scroll_seq = s.line_scroll_seq.wrapping_add(1);
        s.line_messages = cached;
        for c in &mut s.line_conversations {
            if c.id == chat_id {
                c.unread = 0;
            }
        }
        s.line_unread_total = unread;
        cx.notify();
    });
    prefetch_line_chat_media(store.clone(), chat_id.clone(), cached_for_media, cx);

    cx.spawn(async move |cx: &mut AsyncApp| {
        let cid = chat_id.clone();
        let res = spawn_bg(async move { line_core().sync_messages(&cid, 60).await }).await;
        if let Ok(Ok(msgs)) = res {
            let msgs_for_media = msgs.clone();
            let _ = cx.update(|cx| {
                store.update(cx, |s, cx| {
                    if s.line_active_chat.as_deref() == Some(chat_id.as_str()) {
                        s.line_messages = msgs;
                        cx.notify();
                    }
                });
                prefetch_line_chat_media(store.clone(), chat_id, msgs_for_media, cx);
            });
        }
    })
    .detach();
}

/// Tải nền ảnh đại diện (Avatar) của danh sách hội thoại LINE vào `media-cache/`.
fn prefetch_line_avatars(
    store: Entity<AppStore>,
    avatars: Vec<(String, String)>,
    cx: &mut App,
) {
    if avatars.is_empty() {
        return;
    }
    cx.spawn(async move |cx: &mut AsyncApp| {
        for (cid, url) in avatars.into_iter().take(40) {
            let key = format!("av:{cid}");
            let already = store.read_with(cx, |s, _| s.line_media_thumbs.contains_key(&key));
            if already {
                continue;
            }
            let cid_c = cid.clone();
            let url_c = url.clone();
            if let Ok(Ok(path)) = spawn_bg(async move {
                line_core().cache_avatar_jpg(&cid_c, &url_c).await
            })
            .await
            {
                let _ = cx.update(|cx| {
                    store.update(cx, |s, cx| {
                        s.line_media_thumbs.insert(key, path);
                        cx.notify();
                    });
                });
            }
        }
    })
    .detach();
}

/// Tải & giải mã nền hình ảnh, ảnh bìa video và sticker cho phòng chat LINE đang mở.
pub fn prefetch_line_chat_media(
    store: Entity<AppStore>,
    chat_id: String,
    msgs: Vec<line_app::LineMessage>,
    cx: &mut App,
) {
    if msgs.is_empty() {
        return;
    }
    cx.spawn(async move |cx: &mut AsyncApp| {
        // Ưu tiên tải từ tin mới nhất ngược lên (tối đa 40 mục media/lần mở phòng)
        for m in msgs.into_iter().rev().take(60) {
            let still_active = store.read_with(cx, |s, _| {
                s.line_active_chat.as_deref() == Some(chat_id.as_str())
            });
            if !still_active {
                break;
            }
            if m.msg_type == "image"
                && (m.media_url.starts_with("line-e2ee-img://")
                    || m.media_url.starts_with("line-obs://"))
            {
                let key = m.id.clone();
                let already = store.read_with(cx, |s, _| s.line_media_thumbs.contains_key(&key));
                if already {
                    continue;
                }
                let mid = m.id.clone();
                let murl = m.media_url.clone();
                if let Ok(Ok(path)) = spawn_bg(async move {
                    line_core()
                        .cache_message_image_preview_jpg(&mid, &murl)
                        .await
                })
                .await
                {
                    let _ = cx.update(|cx| {
                        store.update(cx, |s, cx| {
                            s.line_media_thumbs.insert(key, path);
                            cx.notify();
                        });
                    });
                }
            } else if m.msg_type == "video"
                && (m.media_url.starts_with("line-e2ee-vid://")
                    || m.media_url.starts_with("line-obs-vid://"))
            {
                let key = m.id.clone();
                let already = store.read_with(cx, |s, _| s.line_media_thumbs.contains_key(&key));
                if already {
                    continue;
                }
                let mid = m.id.clone();
                let murl = m.media_url.clone();
                if let Ok(Ok(path)) = spawn_bg(async move {
                    line_core().cache_video_thumb_jpg(&mid, &murl).await
                })
                .await
                {
                    let _ = cx.update(|cx| {
                        store.update(cx, |s, cx| {
                            s.line_media_thumbs.insert(key, path);
                            cx.notify();
                        });
                    });
                }
            } else if m.msg_type == "sticker" {
                if let Some(stkid) = m.media_url.strip_prefix("line-stk://") {
                    let key = format!("stk:{stkid}");
                    let already =
                        store.read_with(cx, |s, _| s.line_media_thumbs.contains_key(&key));
                    if already {
                        continue;
                    }
                    let stk_owned = stkid.to_string();
                    if let Ok(Ok(path)) = spawn_bg(async move {
                        line_core().cache_sticker_png(&stk_owned).await
                    })
                    .await
                    {
                        let _ = cx.update(|cx| {
                            store.update(cx, |s, cx| {
                                s.line_media_thumbs.insert(key, path);
                                cx.notify();
                            });
                        });
                    }
                }
            }
        }
    })
    .detach();
}

/// Mở xem ảnh LINE ở độ phân giải gốc ngay trong **Lightbox nội bộ** của DPZalo (hỗ trợ zoom, xoay, lướt ảnh, lưu `.jpg`).
pub fn line_open_message_image_full(
    store: Entity<AppStore>,
    msg_id: String,
    media_url: String,
    cx: &mut App,
) {
    let existing_items: Vec<(String, std::path::PathBuf)> = {
        let s = store.read(cx);
        s.line_messages
            .iter()
            .filter(|m| m.msg_type == "image" && !m.unsent)
            .filter_map(|m| {
                s.line_media_thumbs
                    .get(&m.id)
                    .cloned()
                    .map(|p| (m.id.clone(), p))
            })
            .collect()
    };
    cx.spawn(async move |cx: &mut AsyncApp| {
        let mid = msg_id.clone();
        let murl = media_url.clone();
        let res = spawn_bg(async move {
            line_core().cache_message_image_full_jpg(&mid, &murl).await
        })
        .await;
        match res {
            Ok(Ok(path)) => {
                let full_str = path.to_string_lossy().to_string();
                let _ = cx.update(|cx| {
                    store.update(cx, |s, cx| {
                        let mut lb_items: Vec<LightboxItem> = Vec::new();
                        let mut target_idx = 0usize;
                        let mut found = false;
                        for (id, p) in &existing_items {
                            if id == &msg_id {
                                target_idx = lb_items.len();
                                found = true;
                                lb_items.push(LightboxItem::photo(full_str.clone()));
                            } else {
                                lb_items.push(LightboxItem::photo(p.to_string_lossy().to_string()));
                            }
                        }
                        if !found {
                            target_idx = lb_items.len();
                            lb_items.push(LightboxItem::photo(full_str));
                        }
                        s.lightbox = Some(LightboxState {
                            items: lb_items,
                            index: target_idx,
                        });
                        cx.notify();
                    });
                });
            }
            Ok(Err(err)) => {
                let _ = cx.update(|cx| {
                    store.update(cx, |s, cx| s.show_toast(err, true, cx));
                });
            }
            Err(e) => {
                let _ = cx.update(|cx| {
                    store.update(cx, |s, cx| {
                        s.show_toast(format!("Lỗi mở ảnh LINE: {e}"), true, cx);
                    });
                });
            }
        }
    })
    .detach();
}

/// Tải & giải mã tệp Video `.mp4` từ LINE rồi mở phát ngay.
pub fn line_play_video(
    store: Entity<AppStore>,
    msg_id: String,
    media_url: String,
    cx: &mut App,
) {
    let already = store.update(cx, |s, cx| {
        if s.line_video_loading.contains(&msg_id) {
            return true;
        }
        s.line_video_loading.insert(msg_id.clone());
        s.show_toast("Đang tải & giải mã video LINE (.mp4)…", false, cx);
        cx.notify();
        false
    });
    if already {
        return;
    }

    cx.spawn(async move |cx: &mut AsyncApp| {
        let mid = msg_id.clone();
        let murl = media_url.clone();
        let res = spawn_bg(async move { line_core().cache_video_mp4(&mid, &murl).await }).await;
        let _ = cx.update(|cx| {
            store.update(cx, |s, cx| {
                s.line_video_loading.remove(&msg_id);
                cx.notify();
            });
        });
        match res {
            Ok(Ok(path)) => {
                crate::app::open_local(&path.to_string_lossy());
            }
            Ok(Err(err)) => {
                let _ = cx.update(|cx| {
                    store.update(cx, |s, cx| s.show_toast(err, true, cx));
                });
            }
            Err(e) => {
                let _ = cx.update(|cx| {
                    store.update(cx, |s, cx| {
                        s.show_toast(format!("Lỗi tải video LINE: {e}"), true, cx);
                    });
                });
            }
        }
    })
    .detach();
}

/// Lưu Video LINE ra tệp `.mp4` người dùng chọn.
pub fn line_save_video_mp4(
    store: Entity<AppStore>,
    msg_id: String,
    media_url: String,
    cx: &mut App,
) {
    cx.spawn(async move |cx: &mut AsyncApp| {
        let default_name = format!("line_video_{msg_id}.mp4");
        let dest = spawn_bg(async move {
            rfd::AsyncFileDialog::new()
                .set_title("Lưu video LINE (.mp4)")
                .set_file_name(&default_name)
                .add_filter("MP4 Video", &["mp4"])
                .save_file()
                .await
                .map(|h| h.path().to_path_buf())
        })
        .await
        .ok()
        .flatten();
        let Some(mut dest_path) = dest else {
            return;
        };
        if dest_path
            .extension()
            .and_then(|s| s.to_str())
            .map(|e| !e.eq_ignore_ascii_case("mp4"))
            .unwrap_or(true)
        {
            dest_path.set_extension("mp4");
        }
        let d_clone = dest_path.clone();
        let res = spawn_bg(async move {
            line_core()
                .save_video_to_mp4(&msg_id, &media_url, &d_clone)
                .await
        })
        .await;
        match res {
            Ok(Ok(())) => {
                let p_str = dest_path.to_string_lossy().to_string();
                let _ = cx.update(|cx| {
                    store.update(cx, |s, cx| {
                        s.show_toast(format!("Đã lưu video LINE: {p_str}"), false, cx);
                    });
                });
            }
            Ok(Err(err)) => {
                let _ = cx.update(|cx| {
                    store.update(cx, |s, cx| s.show_toast(err, true, cx));
                });
            }
            Err(e) => {
                let _ = cx.update(|cx| {
                    store.update(cx, |s, cx| {
                        s.show_toast(format!("Lỗi lưu video LINE: {e}"), true, cx);
                    });
                });
            }
        }
    })
    .detach();
}

/// Bật/tắt chọn 1 ảnh trong khung chat LINE để tải `.jpg` hàng loạt.
pub fn line_toggle_select_img(store: Entity<AppStore>, msg_id: String, cx: &mut App) {
    store.update(cx, |s, cx| {
        if !s.line_selected_imgs.remove(&msg_id) {
            s.line_selected_imgs.insert(msg_id);
        }
        s.line_select_img_mode = !s.line_selected_imgs.is_empty();
        cx.notify();
    });
}

/// Bỏ chọn toàn bộ ảnh đang chọn trên khung chat LINE.
pub fn line_clear_selected_imgs(store: Entity<AppStore>, cx: &mut App) {
    store.update(cx, |s, cx| {
        s.line_selected_imgs.clear();
        s.line_select_img_mode = false;
        cx.notify();
    });
}

/// Tải toàn bộ các ảnh đã chọn trong khung chat LINE vào 1 thư mục ở định dạng `.jpg`.
pub fn line_download_selected_images(store: Entity<AppStore>, cx: &mut App) {
    let items: Vec<(String, String)> = {
        let s = store.read(cx);
        s.line_messages
            .iter()
            .filter(|m| s.line_selected_imgs.contains(&m.id))
            .map(|m| (m.id.clone(), m.media_url.clone()))
            .collect()
    };
    if items.is_empty() {
        return;
    }
    cx.spawn(async move |cx: &mut AsyncApp| {
        let folder = spawn_bg(async move {
            crate::app::pick_folder_native("Chọn thư mục lưu các ảnh LINE đã chọn (.jpg)", None)
                .await
        })
        .await
        .ok()
        .flatten();
        let Some(dir) = folder else {
            return;
        };
        let dest = std::path::PathBuf::from(&dir);
        let dest_c = dest.clone();
        let count_req = items.len();
        let _ = cx.update(|cx| {
            store.update(cx, |s, cx| {
                s.show_toast(format!("Đang tải {count_req} ảnh LINE sang .jpg…"), false, cx);
            });
        });
        let res = spawn_bg(async move {
            line_core()
                .download_selected_images_jpg(&items, &dest_c)
                .await
        })
        .await;
        match res {
            Ok(Ok(ok_n)) => {
                let d_str = dest.to_string_lossy().to_string();
                crate::app::open_local(&d_str);
                let _ = cx.update(|cx| {
                    store.update(cx, |s, cx| {
                        s.line_selected_imgs.clear();
                        s.show_toast(format!("Đã lưu {ok_n} ảnh (.jpg) vào: {d_str}"), false, cx);
                        cx.notify();
                    });
                });
            }
            Ok(Err(err)) => {
                let _ = cx.update(|cx| {
                    store.update(cx, |s, cx| s.show_toast(err, true, cx));
                });
            }
            Err(e) => {
                let _ = cx.update(|cx| {
                    store.update(cx, |s, cx| {
                        s.show_toast(format!("Lỗi tải nhiều ảnh LINE: {e}"), true, cx);
                    });
                });
            }
        }
    })
    .detach();
}

/// Gửi tin nhắn chữ trực tiếp sang hội thoại LINE đang mở (hỗ trợ trả lời `line_reply_to`).
pub fn line_send_text(store: Entity<AppStore>, text: String, cx: &mut App) {
    let clean = text.trim().to_string();
    if clean.is_empty() {
        return;
    }
    let (Some(chat_id), reply_id) = store.update(cx, |s, cx| {
        let cid = s.line_active_chat.clone();
        let rid = s.line_reply_to.take().map(|m| m.id);
        if rid.is_some() {
            cx.notify();
        }
        (cid, rid)
    }) else {
        return;
    };
    cx.spawn(async move |cx: &mut AsyncApp| {
        let cid = chat_id.clone();
        let txt = clean.clone();
        let rid = reply_id.clone();
        let res = spawn_bg(async move {
            line_core()
                .send_text_reply(&cid, &txt, rid.as_deref())
                .await
        })
        .await;
        match res {
            Ok(Ok(msg)) => {
                let _ = cx.update(|cx| {
                    store.update(cx, |s, cx| {
                        if s.line_active_chat.as_deref() == Some(chat_id.as_str()) {
                            s.line_messages.push(msg.clone());
                            s.line_scroll_seq = s.line_scroll_seq.wrapping_add(1);
                        }
                        if let Some(c) = s.line_conversations.iter_mut().find(|x| x.id == chat_id) {
                            c.last_text = msg.text;
                            c.last_ts = msg.ts;
                        }
                        cx.notify();
                    });
                });
            }
            Ok(Err(err)) => {
                let _ = cx.update(|cx| {
                    store.update(cx, |s, cx| s.show_toast(err, true, cx));
                });
            }
            Err(e) => {
                let _ = cx.update(|cx| {
                    store.update(cx, |s, cx| {
                        s.show_toast(format!("Lỗi gửi tin LINE: {e}"), true, cx);
                    });
                });
            }
        }
    })
    .detach();
}

/// Đăng xuất phiên LINE hiện tại (xoá `session.json` cục bộ và dọn bộ đệm).
pub fn line_logout(store: Entity<AppStore>, cx: &mut App) {
    line_core().logout();
    store.update(cx, |s, cx| {
        s.line_logged_in = false;
        s.line_profile = None;
        s.line_conversations.clear();
        s.line_messages.clear();
        s.line_active_chat = None;
        s.line_unread_total = 0;
        s.line_album_open = false;
        s.line_album_loading = false;
        s.line_albums.clear();
        s.line_active_album = None;
        s.line_album_photos.clear();
        s.line_album_thumbs.clear();
        s.line_album_downloading = false;
        s.line_has_e2ee_keys = false;
        s.line_media_thumbs.clear();
        s.line_video_loading.clear();
        s.line_selected_imgs.clear();
        s.line_status_msg = "Đã đăng xuất LINE".to_string();
        s.show_toast("Đã đăng xuất LINE", false, cx);
        cx.notify();
    });
}

/// Quét lại mã QR 1 lần (vẫn giữ nguyên `certificate` thiết bị) để điện thoại chuyển bộ khoá E2EE sang DPZalo.
pub fn line_resync_e2ee_qr(store: Entity<AppStore>, cx: &mut App) {
    line_core().reset_session_for_e2ee_resync();
    store.update(cx, |s, cx| {
        s.line_logged_in = false;
        s.line_album_open = false;
        s.line_qr_busy = false;
        s.line_status_msg =
            "Đang tạo mã QR mới để đồng bộ bộ khoá giải mã E2EE từ điện thoại…".to_string();
        cx.notify();
    });
    line_start_qr(store, cx);
}

/// Chọn ảnh từ máy tính và gửi thẳng vào phòng chat LINE đang mở (tối đa 5 ảnh).
pub fn line_pick_and_send_image(store: Entity<AppStore>, cx: &mut App) {
    let Some(chat_id) = store.read(cx).line_active_chat.clone() else {
        return;
    };
    cx.spawn(async move |cx: &mut AsyncApp| {
        let mut paths = spawn_bg(async move {
            crate::app::pick_files_native("Chọn ảnh gửi sang LINE (tối đa 5)", true, true).await
        })
        .await
        .unwrap_or_default();
        paths.truncate(5);
        for p in paths {
            let cid = chat_id.clone();
            let path_clone = p.clone();
            let res = spawn_bg(async move {
                let bytes = std::fs::read(&path_clone)
                    .map_err(|e| format!("Không đọc được tệp ảnh: {e}"))?;
                let fname = std::path::Path::new(&path_clone)
                    .file_name()
                    .and_then(|s| s.to_str())
                    .unwrap_or("dpzalo.jpg")
                    .to_string();
                line_core().send_image_bytes(&cid, &bytes, &fname).await
            })
            .await;
            match res {
                Ok(Ok(msg)) => {
                    let _ = cx.update(|cx| {
                        store.update(cx, |s, cx| {
                            if s.line_active_chat.as_deref() == Some(chat_id.as_str()) {
                                s.line_messages.push(msg.clone());
                            }
                            if let Some(c) =
                                s.line_conversations.iter_mut().find(|x| x.id == chat_id)
                            {
                                c.last_text = msg.text;
                                c.last_ts = msg.ts;
                            }
                            cx.notify();
                        });
                    });
                }
                Ok(Err(err)) => {
                    let _ = cx.update(|cx| {
                        store.update(cx, |s, cx| s.show_toast(err, true, cx));
                    });
                }
                Err(e) => {
                    let _ = cx.update(|cx| {
                        store.update(cx, |s, cx| {
                            s.show_toast(format!("Lỗi gửi ảnh LINE: {e}"), true, cx);
                        });
                    });
                }
            }
        }
    })
    .detach();
}

/// Chụp ảnh vùng chọn trên màn hình, tự copy clipboard và gửi thẳng sang phòng chat LINE đang mở.
pub fn line_capture_and_send_screenshot(store: Entity<AppStore>, cx: &mut App) {
    let Some(chat_id) = store.read(cx).line_active_chat.clone() else {
        return;
    };
    let hwnd = crate::system::screenshot::capture_active_window_hwnd();
    cx.spawn(async move |cx: &mut AsyncApp| {
        let cap = spawn_bg(async move {
            tokio::task::spawn_blocking(move || {
                let outcome = crate::system::screenshot::capture_screen(
                    crate::system::screenshot::CaptureMode::Region,
                    true,
                    hwnd,
                )?;
                match outcome {
                    crate::system::screenshot::CaptureOutcome::Captured(shot) => {
                        let _ = crate::app::copy_image_to_clipboard(
                            &[],
                            shot.width as usize,
                            shot.height as usize,
                            shot.rgba,
                        );
                        let bytes = std::fs::read(&shot.path)
                            .map_err(|e| format!("Không đọc được ảnh chụp màn hình: {e}"))?;
                        Ok::<Option<Vec<u8>>, String>(Some(bytes))
                    }
                    crate::system::screenshot::CaptureOutcome::Cancelled => Ok(None),
                }
            })
            .await
            .map_err(|e| format!("Lỗi luồng chụp màn hình: {e}"))?
        })
        .await;

        let img_bytes = match cap {
            Ok(Ok(Some(b))) => b,
            Ok(Ok(None)) => return,
            Ok(Err(err)) => {
                let _ = cx.update(|cx| {
                    store.update(cx, |s, cx| s.show_toast(err, true, cx));
                });
                return;
            }
            Err(e) => {
                let _ = cx.update(|cx| {
                    store.update(cx, |s, cx| {
                        s.show_toast(format!("Lỗi chụp màn hình: {e}"), true, cx);
                    });
                });
                return;
            }
        };

        let cid = chat_id.clone();
        let res = spawn_bg(async move {
            line_core()
                .send_image_bytes(&cid, &img_bytes, "dpzalo-screenshot.jpg")
                .await
        })
        .await;
        match res {
            Ok(Ok(msg)) => {
                let _ = cx.update(|cx| {
                    store.update(cx, |s, cx| {
                        if s.line_active_chat.as_deref() == Some(chat_id.as_str()) {
                            s.line_messages.push(msg.clone());
                        }
                        if let Some(c) = s.line_conversations.iter_mut().find(|x| x.id == chat_id) {
                            c.last_text = msg.text;
                            c.last_ts = msg.ts;
                        }
                        s.show_toast("Đã chụp màn hình (copy Clipboard) & gửi sang LINE", false, cx);
                        cx.notify();
                    });
                });
            }
            Ok(Err(err)) => {
                let _ = cx.update(|cx| {
                    store.update(cx, |s, cx| s.show_toast(err, true, cx));
                });
            }
            Err(e) => {
                let _ = cx.update(|cx| {
                    store.update(cx, |s, cx| {
                        s.show_toast(format!("Lỗi gửi ảnh chụp LINE: {e}"), true, cx);
                    });
                });
            }
        }
    })
    .detach();
}

/// Tải một ảnh trong khung chat LINE (hỗ trợ cả ảnh thường lẫn ảnh E2EE) về máy ở định dạng `.jpg`.
pub fn line_download_message_image(
    store: Entity<AppStore>,
    msg_id: String,
    media_url: String,
    cx: &mut App,
) {
    cx.spawn(async move |cx: &mut AsyncApp| {
        let default_name = format!("line_{msg_id}.jpg");
        let dest = spawn_bg(async move {
            rfd::AsyncFileDialog::new()
                .set_title("Lưu ảnh LINE (.jpg)")
                .set_file_name(&default_name)
                .add_filter("JPEG Image", &["jpg", "jpeg"])
                .save_file()
                .await
                .map(|h| h.path().to_path_buf())
        })
        .await
        .ok()
        .flatten();
        let Some(mut dest_path) = dest else {
            return;
        };
        if dest_path
            .extension()
            .and_then(|s| s.to_str())
            .map(|e| !e.eq_ignore_ascii_case("jpg") && !e.eq_ignore_ascii_case("jpeg"))
            .unwrap_or(true)
        {
            dest_path.set_extension("jpg");
        }
        let d_clone = dest_path.clone();
        let source = if media_url.is_empty() { msg_id } else { media_url };
        let res = spawn_bg(async move {
            line_core()
                .download_message_image_to_jpg(&source, &d_clone)
                .await
        })
        .await;
        match res {
            Ok(Ok(())) => {
                let p_str = dest_path.to_string_lossy().to_string();
                let _ = cx.update(|cx| {
                    store.update(cx, |s, cx| {
                        s.show_toast(format!("Đã lưu ảnh LINE: {p_str}"), false, cx);
                    });
                });
            }
            Ok(Err(err)) => {
                let _ = cx.update(|cx| {
                    store.update(cx, |s, cx| s.show_toast(err, true, cx));
                });
            }
            Err(e) => {
                let _ = cx.update(|cx| {
                    store.update(cx, |s, cx| {
                        s.show_toast(format!("Lỗi tải ảnh LINE: {e}"), true, cx);
                    });
                });
            }
        }
    })
    .detach();
}

/// Mở trình xem Album ảnh LINE (`all_mode = false` lọc theo phòng chat đang mở; `true` tải tất cả Album).
pub fn line_open_albums(store: Entity<AppStore>, all_mode: bool, cx: &mut App) {
    let filter_chat = store.update(cx, |s, cx| {
        s.line_album_open = true;
        s.line_album_loading = true;
        s.line_album_all_mode = all_mode || s.line_active_chat.is_none();
        s.line_active_album = None;
        s.line_album_photos.clear();
        cx.notify();
        if s.line_album_all_mode {
            None
        } else {
            s.line_active_chat.clone()
        }
    });

    cx.spawn(async move |cx: &mut AsyncApp| {
        let res = spawn_bg(async move { line_core().list_albums(filter_chat.as_deref()).await }).await;
        match res {
            Ok(Ok(albums)) => {
                let _ = cx.update(|cx| {
                    store.update(cx, |s, cx| {
                        s.line_album_loading = false;
                        s.line_albums = albums;
                        cx.notify();
                    });
                });
            }
            Ok(Err(err)) => {
                let _ = cx.update(|cx| {
                    store.update(cx, |s, cx| {
                        s.line_album_loading = false;
                        s.show_toast(err, true, cx);
                        cx.notify();
                    });
                });
            }
            Err(e) => {
                let _ = cx.update(|cx| {
                    store.update(cx, |s, cx| {
                        s.line_album_loading = false;
                        s.show_toast(format!("Lỗi tải Album LINE: {e}"), true, cx);
                        cx.notify();
                    });
                });
            }
        }
    })
    .detach();
}

/// Đóng trình xem Album ảnh LINE quay lại khung chat.
pub fn line_close_albums(store: Entity<AppStore>, cx: &mut App) {
    store.update(cx, |s, cx| {
        s.line_album_open = false;
        s.line_active_album = None;
        s.line_album_photos.clear();
        cx.notify();
    });
}

/// Quay lại danh sách Album từ màn hình xem chi tiết ảnh trong 1 Album.
pub fn line_back_to_album_list(store: Entity<AppStore>, cx: &mut App) {
    store.update(cx, |s, cx| {
        s.line_active_album = None;
        s.line_album_photos.clear();
        cx.notify();
    });
}

/// Mở chi tiết 1 Album ảnh LINE: tải danh sách ảnh và tải nền ảnh thumbnail `.jpg` về bộ đệm cục bộ.
pub fn line_select_album(store: Entity<AppStore>, album: line_app::LineAlbum, cx: &mut App) {
    let chat_id = album.chat_id.clone();
    let album_id = album.album_id.clone();
    store.update(cx, |s, cx| {
        s.line_album_open = true;
        s.line_album_loading = true;
        s.line_active_album = Some(album);
        s.line_album_photos.clear();
        cx.notify();
    });

    cx.spawn(async move |cx: &mut AsyncApp| {
        let cid_list = chat_id.clone();
        let aid_list = album_id.clone();
        let res = spawn_bg(async move {
            line_core().list_album_photos(&cid_list, &aid_list).await
        })
        .await;
        let photos = match res {
            Ok(Ok(p)) => p,
            Ok(Err(err)) => {
                let _ = cx.update(|cx| {
                    store.update(cx, |s, cx| {
                        s.line_album_loading = false;
                        s.show_toast(err, true, cx);
                        cx.notify();
                    });
                });
                return;
            }
            Err(e) => {
                let _ = cx.update(|cx| {
                    store.update(cx, |s, cx| {
                        s.line_album_loading = false;
                        s.show_toast(format!("Lỗi mở Album LINE: {e}"), true, cx);
                        cx.notify();
                    });
                });
                return;
            }
        };

        let photos_for_thumbs = photos.clone();
        let _ = cx.update(|cx| {
            store.update(cx, |s, cx| {
                s.line_album_loading = false;
                s.line_album_photos = photos;
                cx.notify();
            });
        });

        // Tải nền tối đa 30 ảnh đầu tiên vào cache `.jpg` để hiện lưới xem trước ngay
        for photo in photos_for_thumbs.into_iter().filter(|p| !p.is_video).take(30) {
            let still_same = store.read_with(cx, |s, _| {
                s.line_active_album
                    .as_ref()
                    .is_some_and(|a| a.album_id == album_id)
            });
            if !still_same {
                break;
            }
            let cid_p = chat_id.clone();
            let aid_p = album_id.clone();
            let oid_key = photo.oid.clone();
            let cached = spawn_bg(async move {
                line_core().cache_album_photo_jpg(&cid_p, &aid_p, &photo).await
            })
            .await;
            if let Ok(Ok(path)) = cached {
                let _ = cx.update(|cx| {
                    store.update(cx, |s, cx| {
                        s.line_album_thumbs.insert(oid_key, path);
                        cx.notify();
                    });
                });
            }
        }
    })
    .detach();
}

/// Lưu 1 ảnh trong Album LINE ra tệp `.jpg` người dùng chọn.
pub fn line_save_album_photo(
    store: Entity<AppStore>,
    photo: line_app::LineAlbumPhoto,
    cx: &mut App,
) {
    let Some(album) = store.read(cx).line_active_album.clone() else {
        return;
    };
    cx.spawn(async move |cx: &mut AsyncApp| {
        let default_name = format!("line_album_{}.jpg", photo.id);
        let dest = spawn_bg(async move {
            rfd::AsyncFileDialog::new()
                .set_title("Lưu ảnh Album LINE (.jpg)")
                .set_file_name(&default_name)
                .add_filter("JPEG Image", &["jpg", "jpeg"])
                .save_file()
                .await
                .map(|h| h.path().to_path_buf())
        })
        .await
        .ok()
        .flatten();
        let Some(mut dest_path) = dest else {
            return;
        };
        if dest_path
            .extension()
            .and_then(|s| s.to_str())
            .map(|e| !e.eq_ignore_ascii_case("jpg") && !e.eq_ignore_ascii_case("jpeg"))
            .unwrap_or(true)
        {
            dest_path.set_extension("jpg");
        }
        let d_clone = dest_path.clone();
        let res = spawn_bg(async move {
            line_core()
                .save_album_photo_to_jpg(&album.chat_id, &album.album_id, &photo, &d_clone)
                .await
        })
        .await;
        match res {
            Ok(Ok(())) => {
                let p_str = dest_path.to_string_lossy().to_string();
                let _ = cx.update(|cx| {
                    store.update(cx, |s, cx| {
                        s.show_toast(format!("Đã lưu ảnh Album (.jpg): {p_str}"), false, cx);
                    });
                });
            }
            Ok(Err(err)) => {
                let _ = cx.update(|cx| {
                    store.update(cx, |s, cx| s.show_toast(err, true, cx));
                });
            }
            Err(e) => {
                let _ = cx.update(|cx| {
                    store.update(cx, |s, cx| {
                        s.show_toast(format!("Lỗi lưu ảnh Album: {e}"), true, cx);
                    });
                });
            }
        }
    })
    .detach();
}

/// Tải toàn bộ ảnh trong Album LINE đang mở về 1 thư mục (tất cả ở định dạng `.jpg`).
pub fn line_download_album_all(store: Entity<AppStore>, cx: &mut App) {
    let (album_opt, photos, busy) = {
        let s = store.read(cx);
        (
            s.line_active_album.clone(),
            s.line_album_photos.clone(),
            s.line_album_downloading,
        )
    };
    let Some(album) = album_opt else {
        return;
    };
    if busy || photos.is_empty() {
        return;
    }
    cx.spawn(async move |cx: &mut AsyncApp| {
        let folder = spawn_bg(async move {
            crate::app::pick_folder_native("Chọn thư mục lưu cả Album LINE (.jpg)", None).await
        })
        .await
        .ok()
        .flatten();
        let Some(base_dir) = folder else {
            return;
        };
        let safe_title: String = album
            .title
            .chars()
            .map(|c| {
                if c.is_alphanumeric() || c == ' ' || c == '-' || c == '_' {
                    c
                } else {
                    '_'
                }
            })
            .take(48)
            .collect();
        let sub_name = if safe_title.trim().is_empty() {
            format!("Album_{}", album.album_id)
        } else {
            safe_title.trim().to_string()
        };
        let dest_dir = std::path::PathBuf::from(&base_dir).join(sub_name);

        let _ = cx.update(|cx| {
            store.update(cx, |s, cx| {
                s.line_album_downloading = true;
                s.show_toast("Đang tải toàn bộ ảnh Album LINE sang .jpg…", false, cx);
                cx.notify();
            });
        });

        let dest_clone = dest_dir.clone();
        let res = spawn_bg(async move {
            line_core()
                .download_album_all_jpg(&album.chat_id, &album.album_id, &photos, &dest_clone)
                .await
        })
        .await;

        match res {
            Ok(Ok(count)) => {
                let d_str = dest_dir.to_string_lossy().to_string();
                crate::app::open_local(&d_str);
                let _ = cx.update(|cx| {
                    store.update(cx, |s, cx| {
                        s.line_album_downloading = false;
                        s.show_toast(
                            format!("Đã tải xong {count} ảnh (.jpg) vào: {d_str}"),
                            false,
                            cx,
                        );
                        cx.notify();
                    });
                });
            }
            Ok(Err(err)) => {
                let _ = cx.update(|cx| {
                    store.update(cx, |s, cx| {
                        s.line_album_downloading = false;
                        s.show_toast(err, true, cx);
                        cx.notify();
                    });
                });
            }
            Err(e) => {
                let _ = cx.update(|cx| {
                    store.update(cx, |s, cx| {
                        s.line_album_downloading = false;
                        s.show_toast(format!("Lỗi tải cả Album LINE: {e}"), true, cx);
                        cx.notify();
                    });
                });
            }
        }
    })
    .detach();
}

/// Vòng nền long-poll trực tiếp `TalkService::fetchOperations` nhận tin nhắn LINE thời gian thực.
pub fn ensure_line_ops_poller(store: Entity<AppStore>, cx: &mut App) {
    if LINE_POLLER_RUNNING
        .compare_exchange(false, true, Ordering::Acquire, Ordering::Relaxed)
        .is_err()
    {
        return;
    }
    cx.spawn(async move |cx: &mut AsyncApp| {
        loop {
            let logged_in = store.read_with(cx, |s, _| s.line_logged_in);
            if !logged_in {
                LINE_POLLER_RUNNING.store(false, Ordering::Release);
                return;
            }
            let res = spawn_bg(async move { line_core().poll_operations().await }).await;
            match res {
                Ok(Ok(incoming_msgs)) if !incoming_msgs.is_empty() => {
                    let active_for_prefetch = store.read_with(cx, |s, _| s.line_active_chat.clone());
                    let msgs_for_prefetch = incoming_msgs.clone();
                    let _ = cx.update(|cx| {
                        store.update(cx, |s, cx| {
                            for m in &incoming_msgs {
                                if s.line_active_chat.as_deref() == Some(m.chat_id.as_str())
                                    && !s.line_messages.iter().any(|x| x.id == m.id)
                                {
                                    s.line_messages.push(m.clone());
                                    s.line_scroll_seq = s.line_scroll_seq.wrapping_add(1);
                                }
                                if !m.mine {
                                    let title = s
                                        .line_conversations
                                        .iter()
                                        .find(|c| c.id == m.chat_id)
                                        .map(|c| c.name.clone())
                                        .unwrap_or_else(|| m.sender_id.clone());
                                    if !s.line_notifs.iter().any(|n| n.id == m.id) {
                                        s.line_notifs.insert(
                                            0,
                                            LineNotifItem {
                                                id: m.id.clone(),
                                                chat_id: m.chat_id.clone(),
                                                title,
                                                body: m.text.clone(),
                                                is_call: m.msg_type == "call",
                                                ts: m.ts,
                                            },
                                        );
                                        if s.line_notifs.len() > 80 {
                                            s.line_notifs.truncate(80);
                                        }
                                        if s.line_rail_tab != 2 {
                                            s.line_unseen_notifs += 1;
                                        }
                                    }
                                }
                                if let Some(c) =
                                    s.line_conversations.iter_mut().find(|x| x.id == m.chat_id)
                                {
                                    c.last_text = m.text.clone();
                                    c.last_ts = m.ts;
                                    if !m.mine
                                        && s.line_active_chat.as_deref() != Some(m.chat_id.as_str())
                                    {
                                        c.unread += 1;
                                        s.line_unread_total += 1;
                                    }
                                }
                                if !m.mine && s.shell_settings.notifications {
                                    let conv_opt = s
                                        .line_conversations
                                        .iter()
                                        .find(|c| c.id == m.chat_id);
                                    let is_muted = conv_opt.map(|c| c.muted).unwrap_or(false);
                                    let title = conv_opt
                                        .map(|c| c.name.clone())
                                        .unwrap_or_else(|| m.sender_id.clone());
                                    if !is_muted || m.msg_type == "call" {
                                        let prefix = if m.msg_type == "call" {
                                            "[LINE · Cuộc gọi]"
                                        } else {
                                            "[LINE]"
                                        };
                                        system::notify_incoming(system::IncomingMessage {
                                            thread_id: format!("line:{}", m.chat_id),
                                            thread_name: format!("{prefix} {title}"),
                                            sender: title,
                                            text: m.text.clone(),
                                            is_group: m.chat_id.starts_with('c'),
                                            mine: false,
                                            muted: false,
                                        });
                                    }
                                }
                            }
                            cx.notify();
                        });
                        if let Some(acid) = active_for_prefetch {
                            prefetch_line_chat_media(store.clone(), acid, msgs_for_prefetch, cx);
                        }
                    });
                }
                _ => {
                    cx.background_executor().timer(Duration::from_secs(3)).await;
                }
            }
        }
    })
    .detach();
}

// ==================== PHA B: GỬI VIDEO/TỆP E2EE, VOICE/FILE, TƯƠNG TÁC, LỊCH SỬ & TÌM KIẾM ====================

/// Chọn Video hoặc Tệp bất kỳ từ máy tính và gửi vào phòng chat LINE (ưu tiên mã hoá E2EE `emv`/`emf`).
pub fn line_pick_and_send_file_or_video(store: Entity<AppStore>, is_video: bool, cx: &mut App) {
    let Some(chat_id) = store.read(cx).line_active_chat.clone() else {
        return;
    };
    cx.spawn(async move |cx: &mut AsyncApp| {
        let picked = spawn_bg(async move {
            let mut dlg = rfd::FileDialog::new();
            dlg = if is_video {
                dlg.set_title("Chọn Video gửi qua LINE (mã hoá E2EE)")
                    .add_filter("Video", &["mp4", "mov", "mkv", "webm", "avi"])
            } else {
                dlg.set_title("Chọn Tệp đính kèm gửi qua LINE (mã hoá E2EE)")
            };
            dlg.pick_file()
        })
        .await
        .ok()
        .flatten();
        let Some(path) = picked else {
            return;
        };
        let fname = path
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or(if is_video { "video.mp4" } else { "file.bin" })
            .to_string();
        let _ = cx.update(|cx| {
            store.update(cx, |s, cx| {
                s.show_toast(
                    format!(
                        "Đang mã hoá & gửi {} '{}' lên LINE…",
                        if is_video { "video" } else { "tệp" },
                        fname
                    ),
                    false,
                    cx,
                );
            });
        });
        let cid = chat_id.clone();
        let fname_c = fname.clone();
        let res = spawn_bg(async move {
            let bytes =
                std::fs::read(&path).map_err(|e| format!("Không đọc được tệp gửi: {e}"))?;
            line_core()
                .send_file_or_video_bytes(&cid, is_video, &bytes, &fname_c, None)
                .await
        })
        .await;
        match res {
            Ok(Ok(msg)) => {
                let _ = cx.update(|cx| {
                    store.update(cx, |s, cx| {
                        if s.line_active_chat.as_deref() == Some(chat_id.as_str()) {
                            s.line_messages.push(msg.clone());
                        }
                        if let Some(c) = s.line_conversations.iter_mut().find(|x| x.id == chat_id) {
                            c.last_text = msg.text.clone();
                            c.last_ts = msg.ts;
                        }
                        s.show_toast(format!("Đã gửi '{}' sang LINE", fname), false, cx);
                        cx.notify();
                    });
                });
            }
            Ok(Err(err)) => {
                let _ = cx.update(|cx| {
                    store.update(cx, |s, cx| s.show_toast(err, true, cx));
                });
            }
            Err(e) => {
                let _ = cx.update(|cx| {
                    store.update(cx, |s, cx| {
                        s.show_toast(format!("Lỗi gửi media LINE: {e}"), true, cx)
                    });
                });
            }
        }
    })
    .detach();
}

/// Tải & giải mã tin nhắn thoại LINE (`.m4a`) rồi mở phát ngay.
pub fn line_play_voice(store: Entity<AppStore>, msg_id: String, media_url: String, cx: &mut App) {
    cx.spawn(async move |cx: &mut AsyncApp| {
        let _ = cx.update(|cx| {
            store.update(cx, |s, cx| {
                s.show_toast("Đang tải & giải mã tin nhắn thoại LINE…", false, cx);
            });
        });
        let res = spawn_bg(async move {
            line_core().cache_voice_m4a(&msg_id, &media_url).await
        })
        .await;
        match res {
            Ok(Ok(path)) => {
                crate::app::open_local(&path.to_string_lossy());
            }
            Ok(Err(err)) => {
                let _ = cx.update(|cx| {
                    store.update(cx, |s, cx| s.show_toast(err, true, cx));
                });
            }
            Err(e) => {
                let _ = cx.update(|cx| {
                    store.update(cx, |s, cx| {
                        s.show_toast(format!("Lỗi phát thoại LINE: {e}"), true, cx)
                    });
                });
            }
        }
    })
    .detach();
}

/// Tải & giải mã tệp đính kèm LINE (`ctype == 14`): mở ngay hoặc lưu ra đường dẫn chọn.
pub fn line_open_or_save_file(
    store: Entity<AppStore>,
    msg_id: String,
    media_url: String,
    save_as: bool,
    cx: &mut App,
) {
    cx.spawn(async move |cx: &mut AsyncApp| {
        let _ = cx.update(|cx| {
            store.update(cx, |s, cx| {
                s.show_toast("Đang tải & giải mã tệp đính kèm LINE…", false, cx);
            });
        });
        let res = spawn_bg(async move {
            line_core().cache_file_attachment(&msg_id, &media_url).await
        })
        .await;
        let (cached_path, orig_name) = match res {
            Ok(Ok(v)) => v,
            Ok(Err(err)) => {
                let _ = cx.update(|cx| {
                    store.update(cx, |s, cx| s.show_toast(err, true, cx));
                });
                return;
            }
            Err(e) => {
                let _ = cx.update(|cx| {
                    store.update(cx, |s, cx| {
                        s.show_toast(format!("Lỗi tải tệp LINE: {e}"), true, cx)
                    });
                });
                return;
            }
        };
        if !save_as {
            crate::app::open_local(&cached_path.to_string_lossy());
            return;
        }
        let default_name = orig_name.clone();
        let dest = spawn_bg(async move {
            rfd::FileDialog::new()
                .set_title("Lưu tệp đính kèm LINE")
                .set_file_name(&default_name)
                .save_file()
        })
        .await
        .ok()
        .flatten();
        let Some(dst) = dest else {
            return;
        };
        let copy_res = std::fs::copy(&cached_path, &dst);
        let _ = cx.update(|cx| {
            store.update(cx, |s, cx| match copy_res {
                Ok(_) => s.show_toast(
                    format!("Đã lưu tệp: {}", dst.to_string_lossy()),
                    false,
                    cx,
                ),
                Err(e) => s.show_toast(format!("Lỗi lưu tệp: {e}"), true, cx),
            });
        });
    })
    .detach();
}

pub fn line_set_reply(store: Entity<AppStore>, msg: Option<line_app::LineMessage>, cx: &mut App) {
    store.update(cx, |s, cx| {
        s.line_reply_to = msg;
        cx.notify();
    });
}

pub fn line_react_message(store: Entity<AppStore>, msg_id: String, code: i32, cx: &mut App) {
    cx.spawn(async move |cx: &mut AsyncApp| {
        let mid = msg_id.clone();
        let res = spawn_bg(async move { line_core().react_message(&mid, code).await }).await;
        match res {
            Ok(Ok(())) => {
                let emoji = line_app::reaction_code_to_emoji(code).unwrap_or("👍");
                let _ = cx.update(|cx| {
                    store.update(cx, |s, cx| {
                        if let Some(m) = s.line_messages.iter_mut().find(|x| x.id == msg_id) {
                            if !m.reactions.split_whitespace().any(|r| r == emoji) {
                                if !m.reactions.is_empty() {
                                    m.reactions.push(' ');
                                }
                                m.reactions.push_str(emoji);
                            }
                        }
                        cx.notify();
                    });
                });
            }
            Ok(Err(err)) => {
                let _ = cx.update(|cx| {
                    store.update(cx, |s, cx| s.show_toast(err, true, cx));
                });
            }
            Err(e) => {
                let _ = cx.update(|cx| {
                    store.update(cx, |s, cx| {
                        s.show_toast(format!("Lỗi thả cảm xúc LINE: {e}"), true, cx)
                    });
                });
            }
        }
    })
    .detach();
}

pub fn line_unsend_message(store: Entity<AppStore>, msg_id: String, cx: &mut App) {
    cx.spawn(async move |cx: &mut AsyncApp| {
        let mid = msg_id.clone();
        let res = spawn_bg(async move { line_core().unsend_message(&mid).await }).await;
        match res {
            Ok(Ok(())) => {
                let _ = cx.update(|cx| {
                    store.update(cx, |s, cx| {
                        if let Some(m) = s.line_messages.iter_mut().find(|x| x.id == msg_id) {
                            m.unsent = true;
                            m.msg_type = "text".into();
                            m.text = "[Tin nhắn đã thu hồi]".into();
                            m.media_url.clear();
                        }
                        s.show_toast("Đã thu hồi tin nhắn LINE", false, cx);
                        cx.notify();
                    });
                });
            }
            Ok(Err(err)) => {
                let _ = cx.update(|cx| {
                    store.update(cx, |s, cx| s.show_toast(err, true, cx));
                });
            }
            Err(e) => {
                let _ = cx.update(|cx| {
                    store.update(cx, |s, cx| {
                        s.show_toast(format!("Lỗi thu hồi tin nhắn: {e}"), true, cx)
                    });
                });
            }
        }
    })
    .detach();
}

pub fn line_open_forward(
    store: Entity<AppStore>,
    msg: Option<line_app::LineMessage>,
    cx: &mut App,
) {
    store.update(cx, |s, cx| {
        s.line_forward_msg = msg;
        cx.notify();
    });
}

pub fn line_confirm_forward(store: Entity<AppStore>, target_chat_id: String, cx: &mut App) {
    let Some(src_msg) = store.update(cx, |s, cx| {
        let m = s.line_forward_msg.take();
        cx.notify();
        m
    }) else {
        return;
    };
    cx.spawn(async move |cx: &mut AsyncApp| {
        let tid = target_chat_id.clone();
        let res = spawn_bg(async move { line_core().forward_message(&tid, &src_msg).await }).await;
        match res {
            Ok(Ok(sent)) => {
                let _ = cx.update(|cx| {
                    store.update(cx, |s, cx| {
                        if s.line_active_chat.as_deref() == Some(target_chat_id.as_str()) {
                            s.line_messages.push(sent);
                        }
                        s.show_toast("Đã chuyển tiếp tin nhắn LINE", false, cx);
                        cx.notify();
                    });
                });
            }
            Ok(Err(err)) => {
                let _ = cx.update(|cx| {
                    store.update(cx, |s, cx| s.show_toast(err, true, cx));
                });
            }
            Err(e) => {
                let _ = cx.update(|cx| {
                    store.update(cx, |s, cx| {
                        s.show_toast(format!("Lỗi chuyển tiếp: {e}"), true, cx)
                    });
                });
            }
        }
    })
    .detach();
}

/// Tải thêm tin nhắn cũ hơn cho phòng chat LINE đang mở (`getPreviousMessagesV2WithRequest`).
pub fn line_load_older_messages(store: Entity<AppStore>, cx: &mut App) {
    let Some(chat_id) = store.update(cx, |s, cx| {
        if s.line_loading_older {
            return None;
        }
        let cid = s.line_active_chat.clone()?;
        s.line_loading_older = true;
        cx.notify();
        Some(cid)
    }) else {
        return;
    };
    cx.spawn(async move |cx: &mut AsyncApp| {
        let cid = chat_id.clone();
        let res = spawn_bg(async move { line_core().load_older_messages(&cid, 50).await }).await;
        match res {
            Ok(Ok((added, all))) => {
                let msgs_for_prefetch = all.clone();
                let _ = cx.update(|cx| {
                    store.update(cx, |s, cx| {
                        s.line_loading_older = false;
                        if s.line_active_chat.as_deref() == Some(chat_id.as_str()) {
                            s.line_messages = all;
                        }
                        if added == 0 {
                            s.show_toast("Đã tải hết lịch sử tin nhắn cũ của phòng này", false, cx);
                        } else {
                            s.show_toast(format!("Đã tải thêm {added} tin nhắn cũ hơn"), false, cx);
                        }
                        cx.notify();
                    });
                    prefetch_line_chat_media(store.clone(), chat_id, msgs_for_prefetch, cx);
                });
            }
            Ok(Err(err)) => {
                let _ = cx.update(|cx| {
                    store.update(cx, |s, cx| {
                        s.line_loading_older = false;
                        s.show_toast(err, true, cx);
                        cx.notify();
                    });
                });
            }
            Err(e) => {
                let _ = cx.update(|cx| {
                    store.update(cx, |s, cx| {
                        s.line_loading_older = false;
                        s.show_toast(format!("Lỗi tải tin nhắn cũ: {e}"), true, cx);
                        cx.notify();
                    });
                });
            }
        }
    })
    .detach();
}

/// Tìm kiếm hội thoại & tin nhắn cục bộ trong `line.db`.
pub fn line_search_update(store: Entity<AppStore>, query: String, cx: &mut App) {
    let trimmed = query.trim().to_string();
    let hits = if trimmed.is_empty() {
        Vec::new()
    } else {
        line_core().search_messages(&trimmed, None)
    };
    store.update(cx, |s, cx| {
        s.line_search_q = query;
        s.line_search_hits = hits;
        cx.notify();
    });
}

// ==================== PHA C: GHIM/MUTE, KHO MEDIA, DANH BẠ, THÀNH VIÊN NHÓM & ALBUM NÂNG CAO ====================

pub fn line_toggle_pin_chat(store: Entity<AppStore>, chat_id: String, cx: &mut App) {
    let next = store
        .read(cx)
        .line_conversations
        .iter()
        .find(|c| c.id == chat_id)
        .map(|c| !c.pinned)
        .unwrap_or(true);
    let core = line_core();
    core.set_conversation_pinned(&chat_id, next);
    let updated = core.db.list_conversations();
    store.update(cx, |s, cx| {
        s.line_conversations = updated;
        s.show_toast(
            if next { "Đã ghim hội thoại lên đầu" } else { "Đã bỏ ghim hội thoại" },
            false,
            cx,
        );
        cx.notify();
    });
}

pub fn line_toggle_mute_chat(store: Entity<AppStore>, chat_id: String, cx: &mut App) {
    let next = store
        .read(cx)
        .line_conversations
        .iter()
        .find(|c| c.id == chat_id)
        .map(|c| !c.muted)
        .unwrap_or(true);
    let core = line_core();
    core.set_conversation_muted(&chat_id, next);
    let updated = core.db.list_conversations();
    store.update(cx, |s, cx| {
        s.line_conversations = updated;
        s.show_toast(
            if next { "Đã tắt thông báo phòng này" } else { "Đã bật lại thông báo phòng này" },
            false,
            cx,
        );
        cx.notify();
    });
}

pub fn line_set_left_tab(store: Entity<AppStore>, tab: u8, cx: &mut App) {
    let need_sync = store.update(cx, |s, cx| {
        s.line_left_tab = tab;
        cx.notify();
        tab == 1 && s.line_contacts.is_empty()
    });
    if need_sync {
        line_sync_contacts(store, cx);
    }
}

pub fn line_sync_contacts(store: Entity<AppStore>, cx: &mut App) {
    cx.spawn(async move |cx: &mut AsyncApp| {
        let res = spawn_bg(async move { line_core().sync_contacts().await }).await;
        match res {
            Ok(Ok(list)) => {
                let _ = cx.update(|cx| {
                    store.update(cx, |s, cx| {
                        s.line_contacts = list;
                        cx.notify();
                    });
                });
            }
            Ok(Err(err)) => {
                let _ = cx.update(|cx| {
                    store.update(cx, |s, cx| s.show_toast(err, true, cx));
                });
            }
            Err(_) => {}
        }
    })
    .detach();
}

/// Mở hoặc tạo khung chat trực tiếp với một liên hệ từ tab Danh bạ LINE.
pub fn line_open_chat_with_contact(
    store: Entity<AppStore>,
    contact: line_app::LineContact,
    cx: &mut App,
) {
    let conv = line_app::LineConversation {
        id: contact.mid.clone(),
        name: contact.name.clone(),
        avatar: contact.avatar.clone(),
        is_group: false,
        last_text: String::new(),
        last_ts: 0,
        unread: 0,
        pinned: false,
        muted: false,
        hidden: false,
        announced_msg_id: String::new(),
        announced_text: String::new(),
    };
    let core = line_core();
    core.db.upsert_conversations(std::slice::from_ref(&conv));
    let convs = core.db.list_conversations();
    store.update(cx, |s, cx| {
        s.line_conversations = convs;
        s.line_left_tab = 0;
        s.line_rail_tab = 0;
        cx.notify();
    });
    line_select_chat(store, contact.mid, cx);
}

pub fn line_open_media_gallery(store: Entity<AppStore>, kind: String, cx: &mut App) {
    let Some(chat_id) = store.read(cx).line_active_chat.clone() else {
        return;
    };
    let items = line_core().media_messages_for(&chat_id, &kind);
    let for_prefetch = items.clone();
    store.update(cx, |s, cx| {
        s.line_album_open = false;
        s.line_members_open = false;
        s.line_media_gallery_open = true;
        s.line_media_gallery_kind = kind;
        s.line_media_gallery_items = items;
        cx.notify();
    });
    prefetch_line_chat_media(store, chat_id, for_prefetch, cx);
}

pub fn line_close_media_gallery(store: Entity<AppStore>, cx: &mut App) {
    store.update(cx, |s, cx| {
        s.line_media_gallery_open = false;
        cx.notify();
    });
}

pub fn line_open_group_members(store: Entity<AppStore>, cx: &mut App) {
    let Some(chat_id) = store.read(cx).line_active_chat.clone() else {
        return;
    };
    store.update(cx, |s, cx| {
        s.line_members_open = true;
        s.line_group_members.clear();
        cx.notify();
    });
    cx.spawn(async move |cx: &mut AsyncApp| {
        let res = spawn_bg(async move { line_core().fetch_group_members(&chat_id).await }).await;
        match res {
            Ok(Ok(members)) => {
                let _ = cx.update(|cx| {
                    store.update(cx, |s, cx| {
                        s.line_group_members = members;
                        cx.notify();
                    });
                });
            }
            Ok(Err(err)) => {
                let _ = cx.update(|cx| {
                    store.update(cx, |s, cx| s.show_toast(err, true, cx));
                });
            }
            Err(_) => {}
        }
    })
    .detach();
}

pub fn line_close_group_members(store: Entity<AppStore>, cx: &mut App) {
    store.update(cx, |s, cx| {
        s.line_members_open = false;
        cx.notify();
    });
}

/// Tạo Album ảnh mới ngay trong phòng chat LINE đang mở.
pub fn line_create_album(store: Entity<AppStore>, title: String, cx: &mut App) {
    let clean = title.trim().to_string();
    if clean.is_empty() {
        store.update(cx, |s, cx| s.show_toast("Hãy nhập tên Album mới", true, cx));
        return;
    }
    let Some(chat_id) = store.read(cx).line_active_chat.clone() else {
        store.update(cx, |s, cx| {
            s.show_toast("Hãy chọn một phòng chat LINE trước khi tạo Album", true, cx)
        });
        return;
    };
    store.update(cx, |s, cx| {
        s.line_album_creating = true;
        cx.notify();
    });
    cx.spawn(async move |cx: &mut AsyncApp| {
        let res = spawn_bg(async move { line_core().create_album(&chat_id, &clean).await }).await;
        match res {
            Ok(Ok(alb)) => {
                let _ = cx.update(|cx| {
                    store.update(cx, |s, cx| {
                        s.line_album_creating = false;
                        s.line_albums.insert(0, alb.clone());
                        s.show_toast(format!("Đã tạo Album '{}'", alb.title), false, cx);
                        cx.notify();
                    });
                });
            }
            Ok(Err(err)) => {
                let _ = cx.update(|cx| {
                    store.update(cx, |s, cx| {
                        s.line_album_creating = false;
                        s.show_toast(err, true, cx);
                        cx.notify();
                    });
                });
            }
            Err(e) => {
                let _ = cx.update(|cx| {
                    store.update(cx, |s, cx| {
                        s.line_album_creating = false;
                        s.show_toast(format!("Lỗi tạo Album: {e}"), true, cx);
                        cx.notify();
                    });
                });
            }
        }
    })
    .detach();
}

/// Chọn ảnh từ máy tính để tải thêm vào Album LINE đang mở.
pub fn line_pick_and_upload_album_photo(store: Entity<AppStore>, cx: &mut App) {
    let Some(alb) = store.read(cx).line_active_album.clone() else {
        return;
    };
    cx.spawn(async move |cx: &mut AsyncApp| {
        let files = spawn_bg(async move {
            rfd::FileDialog::new()
                .set_title("Chọn ảnh thêm vào Album LINE")
                .add_filter("Hình ảnh", &["jpg", "jpeg", "png", "webp"])
                .pick_files()
        })
        .await
        .ok()
        .flatten();
        let Some(paths) = files else {
            return;
        };
        if paths.is_empty() {
            return;
        }
        let _ = cx.update(|cx| {
            store.update(cx, |s, cx| {
                s.show_toast(
                    format!("Đang tải {} ảnh vào Album '{}'…", paths.len(), alb.title),
                    false,
                    cx,
                );
            });
        });
        let alb_c = alb.clone();
        let count = spawn_bg(async move {
            let mut ok = 0usize;
            for p in paths.into_iter().take(20) {
                let fname = p
                    .file_name()
                    .and_then(|s| s.to_str())
                    .unwrap_or("photo.jpg")
                    .to_string();
                if let Ok(bytes) = std::fs::read(&p) {
                    if line_core()
                        .upload_album_photo(&alb_c.chat_id, &alb_c.album_id, &bytes, &fname)
                        .await
                        .is_ok()
                    {
                        ok += 1;
                    }
                }
            }
            ok
        })
        .await
        .unwrap_or(0);
        let _ = cx.update(|cx| {
            store.update(cx, |s, cx| {
                s.show_toast(
                    format!("Đã thêm {count} ảnh vào Album '{}'", alb.title),
                    count == 0,
                    cx,
                );
            });
            line_select_album(store.clone(), alb, cx);
        });
    })
    .detach();
}

/// Tải & phát Video nằm trong Album LINE (`/oa/r/album/v/{oid}`).
pub fn line_play_album_video(
    store: Entity<AppStore>,
    photo: line_app::LineAlbumPhoto,
    cx: &mut App,
) {
    let Some(alb) = store.read(cx).line_active_album.clone() else {
        return;
    };
    cx.spawn(async move |cx: &mut AsyncApp| {
        let _ = cx.update(|cx| {
            store.update(cx, |s, cx| {
                s.show_toast("Đang tải Video từ Album LINE…", false, cx);
            });
        });
        let res = spawn_bg(async move {
            line_core()
                .cache_album_video_mp4(&alb.chat_id, &alb.album_id, &photo)
                .await
        })
        .await;
        match res {
            Ok(Ok(path)) => {
                crate::app::open_local(&path.to_string_lossy());
            }
            Ok(Err(err)) => {
                let _ = cx.update(|cx| {
                    store.update(cx, |s, cx| s.show_toast(err, true, cx));
                });
            }
            Err(e) => {
                let _ = cx.update(|cx| {
                    store.update(cx, |s, cx| {
                        s.show_toast(format!("Lỗi tải video Album: {e}"), true, cx)
                    });
                });
            }
        }
    })
    .detach();
}

// ==================== PHA D: ĐA TÀI KHOẢN LINE CÓ MÃ PIN 6 SỐ & CALLSERVICE ====================

pub fn line_open_account_modal(store: Entity<AppStore>, cx: &mut App) {
    let list = line_core().list_accounts();
    store.update(cx, |s, cx| {
        s.line_accounts = list;
        s.line_account_modal_open = true;
        s.line_account_pin_target = None;
        cx.notify();
    });
}

pub fn line_close_account_modal(store: Entity<AppStore>, cx: &mut App) {
    store.update(cx, |s, cx| {
        s.line_account_modal_open = false;
        s.line_account_pin_target = None;
        cx.notify();
    });
}

pub fn line_start_pin_for_account(
    store: Entity<AppStore>,
    mid: String,
    name: String,
    is_set_pin: bool,
    cx: &mut App,
) {
    store.update(cx, |s, cx| {
        s.line_account_pin_target = Some((mid, name, is_set_pin));
        cx.notify();
    });
}

/// Xác thực mã PIN 6 số để đặt PIN hoặc chuyển sang tài khoản LINE khác hoàn toàn độc lập.
pub fn line_submit_account_pin(
    store: Entity<AppStore>,
    pin: String,
    old_pin: String,
    cx: &mut App,
) {
    let Some((target_mid, target_name, is_set_pin)) =
        store.read(cx).line_account_pin_target.clone()
    else {
        return;
    };
    if is_set_pin {
        let old_opt = if old_pin.trim().is_empty() {
            None
        } else {
            Some(old_pin.as_str())
        };
        match line_core().set_account_pin(&target_mid, old_opt, &pin) {
            Ok(()) => {
                let updated = line_core().list_accounts();
                store.update(cx, |s, cx| {
                    s.line_accounts = updated;
                    s.line_account_pin_target = None;
                    s.show_toast(format!("Đã cập nhật mã PIN 6 số cho {target_name}"), false, cx);
                    cx.notify();
                });
            }
            Err(err) => {
                store.update(cx, |s, cx| s.show_toast(err, true, cx));
            }
        }
        return;
    }
    match line_core().switch_account_with_pin(&target_mid, &pin) {
        Ok(new_core) => {
            swap_line_core(new_core.clone());
            LINE_POLLER_RUNNING.store(false, Ordering::Release);
            let convs = new_core.db.list_conversations();
            let unread = new_core.db.total_unread();
            let contacts = new_core.list_contacts();
            let accs = new_core.list_accounts();
            let has_e2ee = new_core.has_e2ee_keys();
            store.update(cx, |s, cx| {
                s.line_account_modal_open = false;
                s.line_account_pin_target = None;
                s.line_accounts = accs;
                s.line_conversations = convs;
                s.line_unread_total = unread;
                s.line_contacts = contacts;
                s.line_active_chat = None;
                s.line_messages.clear();
                s.line_media_thumbs.clear();
                s.line_selected_imgs.clear();
                s.line_album_open = false;
                s.line_media_gallery_open = false;
                s.line_members_open = false;
                s.line_reply_to = None;
                s.line_has_e2ee_keys = has_e2ee;
                s.show_toast(format!("Đã chuyển sang tài khoản LINE: {target_name}"), false, cx);
                cx.notify();
            });
            line_restore_session_and_sync(store, cx);
        }
        Err(err) => {
            store.update(cx, |s, cx| s.show_toast(err, true, cx));
        }
    }
}

/// Tạo thư mục cách ly độc lập cho tài khoản LINE mới và mở màn hình QR đăng nhập.
pub fn line_add_new_account(store: Entity<AppStore>, cx: &mut App) {
    match line_core().prepare_new_account_core() {
        Ok(new_core) => {
            swap_line_core(new_core);
            LINE_POLLER_RUNNING.store(false, Ordering::Release);
            store.update(cx, |s, cx| {
                s.line_account_modal_open = false;
                s.line_account_pin_target = None;
                s.line_logged_in = false;
                s.line_profile = None;
                s.line_conversations.clear();
                s.line_messages.clear();
                s.line_active_chat = None;
                s.line_media_thumbs.clear();
                s.line_qr_busy = false;
                s.line_status_msg = "Quét mã QR để thêm tài khoản LINE mới độc lập".to_string();
                cx.notify();
            });
            line_start_qr(store, cx);
        }
        Err(err) => {
            store.update(cx, |s, cx| s.show_toast(err, true, cx));
        }
    }
}

/// Tạo đường dẫn phòng gọi nhóm LINE (`CallService::createGroupCallUrl`), tự copy Clipboard và hiển thị thanh thao tác.
pub fn line_create_group_call_url(store: Entity<AppStore>, cx: &mut App) {
    let title = store
        .read(cx)
        .line_active_chat
        .as_ref()
        .and_then(|cid| {
            store
                .read(cx)
                .line_conversations
                .iter()
                .find(|c| &c.id == cid)
                .map(|c| c.name.clone())
        })
        .unwrap_or_else(|| "Phòng gọi DPZalo".to_string());
    store.update(cx, |s, cx| {
        s.show_toast("Đang tạo đường dẫn phòng gọi nhóm LINE…", false, cx);
    });
    cx.spawn(async move |cx: &mut AsyncApp| {
        let res = spawn_bg(async move { line_core().create_group_call_url(&title).await }).await;
        match res {
            Ok(Ok(url)) => {
                if let Ok(mut cb) = arboard::Clipboard::new() {
                    let _ = cb.set_text(url.clone());
                }
                let _ = cx.update(|cx| {
                    store.update(cx, |s, cx| {
                        s.line_call_link = Some(url.clone());
                        s.show_toast("Đã tạo link gọi nhóm LINE & copy vào Clipboard!", false, cx);
                        cx.notify();
                    });
                });
            }
            Ok(Err(err)) => {
                let _ = cx.update(|cx| {
                    store.update(cx, |s, cx| s.show_toast(err, true, cx));
                });
            }
            Err(e) => {
                let _ = cx.update(|cx| {
                    store.update(cx, |s, cx| {
                        s.show_toast(format!("Lỗi tạo link gọi nhóm: {e}"), true, cx)
                    });
                });
            }
        }
    })
    .detach();
}

// ==================== CHUẨN LINE PC: RAIL TABS, CHAT FOLDERS, MENU CHUỘT PHẢI, LIGHTBOX & CTRL+V ====================

/// Chuyển tab trên thanh Rail khi đang chọn nền tảng LINE: 0 = Tin nhắn, 1 = Danh bạ, 2 = Thông báo.
pub fn line_set_rail_tab(store: Entity<AppStore>, tab: u8, cx: &mut App) {
    let (need_sync_contacts, need_seed_notifs) = store.update(cx, |s, cx| {
        s.line_rail_tab = tab;
        s.line_left_tab = if tab == 1 { 1 } else { 0 };
        s.close_popovers();
        if tab == 2 {
            s.line_unseen_notifs = 0;
        }
        cx.notify();
        (
            tab == 1 && s.line_contacts.is_empty(),
            tab == 2 && s.line_notifs.is_empty(),
        )
    });
    if need_sync_contacts {
        line_sync_contacts(store.clone(), cx);
    }
    if need_seed_notifs {
        let core = line_core();
        let convs = core.db.list_conversations();
        let mut seeded = Vec::new();
        for c in convs.iter().take(30) {
            if c.unread > 0 || c.last_text.contains("Cuộc gọi") {
                seeded.push(LineNotifItem {
                    id: format!("seed_{}_{}", c.id, c.last_ts),
                    chat_id: c.id.clone(),
                    title: c.name.clone(),
                    body: if c.unread > 0 {
                        format!("({} tin chưa đọc) {}", c.unread, c.last_text)
                    } else {
                        c.last_text.clone()
                    },
                    is_call: c.last_text.contains("Cuộc gọi"),
                    ts: c.last_ts,
                });
            }
        }
        store.update(cx, |s, cx| {
            s.line_notifs = seeded;
            cx.notify();
        });
    }
}

pub fn line_set_chat_filter(store: Entity<AppStore>, filter: u8, cx: &mut App) {
    store.update(cx, |s, cx| {
        s.line_chat_filter = filter;
        cx.notify();
    });
}

/// Mở ảnh trong Album LINE trực tiếp bằng Lightbox nội bộ của DPZalo (hỗ trợ lướt toàn bộ ảnh trong Album).
pub fn line_open_album_photo_lightbox(
    store: Entity<AppStore>,
    clicked_oid: String,
    cx: &mut App,
) {
    let (items, idx) = {
        let s = store.read(cx);
        let mut list = Vec::new();
        let mut found_idx = 0usize;
        for p in &s.line_album_photos {
            if p.is_video {
                continue;
            }
            if let Some(path) = s.line_album_thumbs.get(&p.oid) {
                if p.oid == clicked_oid {
                    found_idx = list.len();
                }
                list.push(LightboxItem::photo(path.to_string_lossy().to_string()));
            }
        }
        (list, found_idx)
    };
    if items.is_empty() {
        return;
    }
    store.update(cx, |s, cx| {
        s.lightbox = Some(LightboxState { items, index: idx });
        cx.notify();
    });
}

/// Sao chép văn bản tin nhắn LINE vào Clipboard Windows.
pub fn line_copy_text(store: Entity<AppStore>, text: String, cx: &mut App) {
    if let Ok(mut cb) = arboard::Clipboard::new() {
        if cb.set_text(text).is_ok() {
            store.update(cx, |s, cx| {
                s.show_toast("Đã sao chép nội dung vào Clipboard", false, cx)
            });
            return;
        }
    }
    store.update(cx, |s, cx| s.show_toast("Không thể ghi Clipboard", true, cx));
}

/// Sao chép ảnh LINE (từ khung chat hoặc Album) dưới dạng bitmap vào Clipboard Windows để dán Ctrl+V.
pub fn line_copy_image_to_clipboard(
    store: Entity<AppStore>,
    target: LineMediaMenuTarget,
    cx: &mut App,
) {
    let active_alb = store.read(cx).line_active_album.clone();
    cx.spawn(async move |cx: &mut AsyncApp| {
        let res = spawn_bg(async move {
            let path = match target {
                LineMediaMenuTarget::ChatMessage {
                    msg_id, media_url, ..
                } => {
                    line_core()
                        .cache_message_image_full_jpg(&msg_id, &media_url)
                        .await?
                }
                LineMediaMenuTarget::AlbumPhoto { photo } => {
                    let alb = active_alb
                        .ok_or_else(|| "Không xác định được Album LINE".to_string())?;
                    line_core()
                        .cache_album_photo_jpg(&alb.chat_id, &alb.album_id, &photo)
                        .await?
                }
            };
            let raw = std::fs::read(&path).map_err(|e| format!("Lỗi đọc ảnh cache: {e}"))?;
            let img = image::load_from_memory(&raw)
                .map_err(|e| format!("Lỗi giải mã ảnh: {e}"))?
                .to_rgba8();
            let (w, h) = img.dimensions();
            let mut cb = arboard::Clipboard::new()
                .map_err(|e| format!("Không mở được Clipboard: {e}"))?;
            cb.set_image(arboard::ImageData {
                width: w as usize,
                height: h as usize,
                bytes: std::borrow::Cow::Owned(img.into_raw()),
            })
            .map_err(|e| format!("Lỗi copy ảnh vào Clipboard: {e}"))
        })
        .await;
        let _ = cx.update(|cx| {
            store.update(cx, |s, cx| match res {
                Ok(Ok(())) => s.show_toast(
                    "Đã sao chép ảnh vào Clipboard (dán bằng Ctrl+V)",
                    false,
                    cx,
                ),
                Ok(Err(err)) => s.show_toast(err, true, cx),
                Err(e) => s.show_toast(format!("Lỗi sao chép ảnh: {e}"), true, cx),
            });
        });
    })
    .detach();
}

/// Dán ảnh trực tiếp từ Clipboard Windows (`Ctrl+V`) và gửi mã hoá E2EE vào phòng chat LINE đang mở.
pub fn line_try_paste_clipboard_image(store: Entity<AppStore>, cx: &mut App) -> bool {
    let Some(chat_id) = store.read(cx).line_active_chat.clone() else {
        return false;
    };
    let Ok(mut cb) = arboard::Clipboard::new() else {
        return false;
    };
    let Ok(img_data) = cb.get_image() else {
        return false;
    };
    let w = img_data.width as u32;
    let h = img_data.height as u32;
    let rgba = img_data.bytes.into_owned();
    if w == 0 || h == 0 || rgba.is_empty() {
        return false;
    }
    store.update(cx, |s, cx| {
        s.show_toast("Đang mã hoá E2EE & gửi ảnh từ Clipboard sang LINE…", false, cx);
    });
    cx.spawn(async move |cx: &mut AsyncApp| {
        let cid = chat_id.clone();
        let res = spawn_bg(async move {
            let buf = image::RgbaImage::from_raw(w, h, rgba)
                .ok_or_else(|| "Dữ liệu ảnh Clipboard không hợp lệ".to_string())?;
            let mut jpg_bytes = Vec::new();
            image::DynamicImage::ImageRgba8(buf)
                .to_rgb8()
                .write_to(
                    &mut std::io::Cursor::new(&mut jpg_bytes),
                    image::ImageFormat::Jpeg,
                )
                .map_err(|e| format!("Lỗi nén ảnh Clipboard sang JPG: {e}"))?;
            let msg = line_core()
                .send_image_bytes(&cid, &jpg_bytes, "clipboard.jpg")
                .await?;
            let cache_dir = line_core().line_dir.join("media-cache");
            let _ = std::fs::create_dir_all(&cache_dir);
            let clean_id: String = msg
                .id
                .chars()
                .map(|c| {
                    if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                        c
                    } else {
                        '_'
                    }
                })
                .take(64)
                .collect();
            let cache_p = cache_dir.join(format!("img_{clean_id}.jpg"));
            let _ = std::fs::write(&cache_p, &jpg_bytes);
            Ok::<(line_app::LineMessage, std::path::PathBuf), String>((msg, cache_p))
        })
        .await;
        match res {
            Ok(Ok((msg, cache_p))) => {
                let _ = cx.update(|cx| {
                    store.update(cx, |s, cx| {
                        s.line_media_thumbs.insert(msg.id.clone(), cache_p);
                        if s.line_active_chat.as_deref() == Some(chat_id.as_str()) {
                            s.line_messages.push(msg.clone());
                            s.line_scroll_seq = s.line_scroll_seq.wrapping_add(1);
                        }
                        if let Some(c) = s.line_conversations.iter_mut().find(|x| x.id == chat_id) {
                            c.last_text = "[Hình ảnh]".into();
                            c.last_ts = msg.ts;
                        }
                        s.show_toast("Đã gửi ảnh từ Clipboard sang LINE", false, cx);
                        cx.notify();
                    });
                });
            }
            Ok(Err(err)) => {
                let _ = cx.update(|cx| {
                    store.update(cx, |s, cx| s.show_toast(err, true, cx));
                });
            }
            Err(e) => {
                let _ = cx.update(|cx| {
                    store.update(cx, |s, cx| {
                        s.show_toast(format!("Lỗi gửi ảnh Clipboard: {e}"), true, cx)
                    });
                });
            }
        }
    })
    .detach();
    true
}

/// Lưu nhanh tin nhắn/ảnh vào Keep Memo (gửi sang chính MID của mình).
pub fn line_save_to_keep_memo(
    store: Entity<AppStore>,
    msg: line_app::LineMessage,
    cx: &mut App,
) {
    cx.spawn(async move |cx: &mut AsyncApp| {
        let res = spawn_bg(async move {
            let core = line_core();
            let my_mid = core.current_session().map(|s| s.mid).unwrap_or_default();
            if my_mid.is_empty() {
                return Err("Chưa đăng nhập LINE".to_string());
            }
            core.forward_message(&my_mid, &msg).await.map(|_| ())
        })
        .await;
        let _ = cx.update(|cx| {
            store.update(cx, |s, cx| match res {
                Ok(Ok(())) => s.show_toast("Đã lưu vào Keep Memo LINE", false, cx),
                Ok(Err(err)) => s.show_toast(format!("Keep Memo: {err}"), true, cx),
                Err(e) => s.show_toast(format!("Lỗi Keep Memo: {e}"), true, cx),
            });
        });
    })
    .detach();
}

/// Ghim một tin nhắn lên thanh Thông báo cố định trên đầu phòng chat LINE (Announce).
pub fn line_announce_message(
    store: Entity<AppStore>,
    chat_id: String,
    msg_id: String,
    text: String,
    cx: &mut App,
) {
    let core = line_core();
    core.set_conversation_announcement(&chat_id, &msg_id, &text);
    let convs = core.db.list_conversations();
    store.update(cx, |s, cx| {
        s.line_conversations = convs;
        s.show_toast(
            if msg_id.is_empty() {
                "Đã gỡ thông báo ghim"
            } else {
                "Đã ghim thông báo lên đầu phòng chat"
            },
            false,
            cx,
        );
        cx.notify();
    });
}

/// Xoá tin nhắn chỉ ở phía máy cục bộ (`line.db`).
pub fn line_delete_message_local(store: Entity<AppStore>, msg_id: String, cx: &mut App) {
    line_core().delete_message_local(&msg_id);
    store.update(cx, |s, cx| {
        s.line_messages.retain(|m| m.id != msg_id);
        s.show_toast("Đã xoá tin nhắn ở phía máy này", false, cx);
        cx.notify();
    });
}

/// Đánh dấu một hội thoại đã đọc ngay từ menu chuột phải (không cần mở phòng).
pub fn line_mark_chat_read(store: Entity<AppStore>, chat_id: String, cx: &mut App) {
    let core = line_core();
    core.db.mark_conversation_read(&chat_id);
    let unread = core.db.total_unread();
    store.update(cx, |s, cx| {
        if let Some(c) = s.line_conversations.iter_mut().find(|x| x.id == chat_id) {
            c.unread = 0;
        }
        s.line_unread_total = unread;
        cx.notify();
    });
    cx.spawn(async move |_cx: &mut AsyncApp| {
        let _ = spawn_bg(async move {
            line_core().mark_conversation_read_remote(&chat_id).await;
        })
        .await;
    })
    .detach();
}

/// Ẩn hội thoại LINE khỏi danh sách (tự hiện lại khi có tin nhắn mới đến).
pub fn line_hide_chat(store: Entity<AppStore>, chat_id: String, cx: &mut App) {
    let core = line_core();
    core.set_conversation_hidden(&chat_id, true);
    let convs = core.db.list_conversations();
    store.update(cx, |s, cx| {
        s.line_conversations = convs;
        if s.line_active_chat.as_deref() == Some(chat_id.as_str()) {
            s.line_active_chat = None;
            s.line_messages.clear();
        }
        s.show_toast("Đã ẩn hội thoại LINE (sẽ tự hiện lại khi có tin mới)", false, cx);
        cx.notify();
    });
}

/// Xoá lịch sử tin nhắn cục bộ của một phòng chat trong `line.db`.
pub fn line_clear_chat_local(store: Entity<AppStore>, chat_id: String, cx: &mut App) {
    let core = line_core();
    core.clear_conversation_messages_local(&chat_id);
    let convs = core.db.list_conversations();
    store.update(cx, |s, cx| {
        s.line_conversations = convs;
        if s.line_active_chat.as_deref() == Some(chat_id.as_str()) {
            s.line_messages.clear();
        }
        s.show_toast("Đã xoá lịch sử cục bộ của phòng chat trên máy này", false, cx);
        cx.notify();
    });
}
