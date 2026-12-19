//! Điều phối toàn bộ tác vụ nền tảng LINE cá nhân kết nối TRỰC TIẾP (Pure Rust Direct):
//! - Đăng nhập QR trực tiếp tới `https://legy.line-apps.com` từ bất cứ đâu (không cần NUC).
//! - Hiển thị mã xác nhận 6 số E2EE trên DPChat, lưu phiên cục bộ tại `<data_dir>/platforms/line/`.
//! - Đồng bộ hội thoại, tin nhắn, gửi chữ và long-poll realtime đẩy thông báo Windows `[LINE]`.

use std::collections::HashSet;
use std::io::Write as _;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock, RwLock};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use gpui::{App, AsyncApp, Entity};
use tokio::sync::Semaphore;

use crate::app::spawn_bg;
use crate::app::store::{AppStore, LineMediaMenuTarget, LineNotifItem, PlatformKind};
use crate::app::types::{LightboxItem, LightboxState};
use crate::system;

static LINE_CORE: OnceLock<RwLock<line_app::LineCore>> = OnceLock::new();
static LINE_POLLER_RUNNING: AtomicBool = AtomicBool::new(false);
static LINE_QR_GEN: AtomicU64 = AtomicU64::new(0);
static LINE_STK_INFLIGHT: OnceLock<Mutex<HashSet<String>>> = OnceLock::new();
static LINE_STK_SEM: OnceLock<Arc<Semaphore>> = OnceLock::new();

fn line_stk_inflight() -> &'static Mutex<HashSet<String>> {
    LINE_STK_INFLIGHT.get_or_init(|| Mutex::new(HashSet::new()))
}

fn line_stk_sem() -> Arc<Semaphore> {
    LINE_STK_SEM.get_or_init(|| Arc::new(Semaphore::new(4))).clone()
}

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
            .unwrap_or_else(|_| std::env::temp_dir().join("dpchat"));
        let core = line_app::LineCore::open(&base).unwrap_or_else(|_| {
            line_app::LineCore::open(&std::env::temp_dir().join("dpchat-line-fallback"))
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

/// Khôi phục phiên LINE ở tác vụ nền (dùng chung cho `boot_session` lúc mở phần mềm).
/// Đặt trần 6 giây cho bước xác thực mạng: nếu mạng LINE chậm, vẫn trả ngay phiên cục bộ đã lưu rồi đồng bộ ngầm sau.
pub async fn restore_line_session_bg() -> Option<line_app::LineSession> {
    let core = line_core();
    match tokio::time::timeout(
        std::time::Duration::from_secs(6),
        core.restore_and_verify_session(),
    )
    .await
    {
        Ok(sess) => sess,
        Err(_) => core.current_session(),
    }
}

/// Áp dụng phiên LINE đã xác thực thành công vào `AppStore` và bắt đầu đồng bộ hội thoại + realtime.
pub fn apply_restored_line_session(
    store: Entity<AppStore>,
    s_line: line_app::LineSession,
    activate_if_no_zalo: bool,
    cx: &mut App,
) {
    let prof = s_line.profile.clone();
    let core = line_core();
    let has_e2ee = core.has_e2ee_keys();
    let accounts = core.list_accounts();
    let convs = core.db.list_conversations();
    let unread = core.db.total_unread();
    let (rc, tc) = core.recalled_and_trash_counts();
    let contacts = core.list_contacts();
    store.update(cx, |s, cx| {
        let was_any = s.logged_in || s.line_logged_in;
        s.line_bridge_online = true;
        s.line_logged_in = true;
        s.line_has_e2ee_keys = has_e2ee;
        s.line_accounts = accounts;
        s.line_profile = Some(prof.clone());
        s.line_recalled_count = rc;
        s.line_trash_count = tc;
        if s.line_conversations.is_empty() {
            s.line_conversations = convs;
            s.line_unread_total = unread;
        }
        if s.line_contacts.is_empty() {
            s.line_contacts = contacts;
        }
        s.line_status_msg = format!("Đã kết nối trực tiếp LINE ({})", prof.name);
        if activate_if_no_zalo && !s.logged_in {
            s.active_platform = PlatformKind::Line;
        }
        if !was_any {
            cx.emit(crate::app::AppEvent::LoggedInChanged(true));
        }
        cx.notify();
    });
    let auto_sync_on = crate::app::startup_sync::is_enabled(&store.read(cx).shell_settings);
    if auto_sync_on {
        crate::app::startup_sync::trigger_platform_silent_sync(
            store.clone(),
            crate::app::startup_sync::SyncPlatform::Line,
            "line_restore",
            cx,
        );
    } else {
        line_sync_conversations(store.clone(), cx);
    }
    ensure_line_ops_poller(store, cx);
}

/// Huỷ phiên quét mã QR LINE đang chờ.
pub fn line_cancel_qr(store: Entity<AppStore>, cx: &mut App) {
    LINE_QR_GEN.fetch_add(1, Ordering::AcqRel);
    store.update(cx, |s, cx| {
        s.line_qr_busy = false;
        s.line_qr_png_b64 = None;
        s.line_qr_pin.clear();
        s.line_qr_session = None;
        s.line_status_msg =
            "Đã huỷ phiên quét QR LINE. Bấm \"Tạo mã QR\" để bắt đầu lại.".to_string();
        cx.notify();
    });
}

/// Chuyển qua lại giữa nền tảng Zalo và LINE trên thanh Rail bên trái (hoặc trên màn hình đăng nhập).
pub fn switch_platform(store: Entity<AppStore>, platform: PlatformKind, cx: &mut App) {
    let (should_init_line, should_start_zalo_qr, should_start_line_qr, should_init_tg) =
        store.update(cx, |s, cx| {
            if s.active_platform == platform {
                return (false, false, false, false);
            }
            s.active_platform = platform;
            s.trim_inactive_platform_state();
            let mut init_line = false;
            let mut start_zalo_qr = false;
            let mut start_line_qr = false;
            let mut init_tg = false;
            if platform == PlatformKind::Line {
                let core = line_core();
                s.line_has_e2ee_keys = core.has_e2ee_keys();
                s.line_accounts = core.list_accounts();
                let (rc, tc) = core.recalled_and_trash_counts();
                s.line_recalled_count = rc;
                s.line_trash_count = tc;
                if s.line_conversations.is_empty() {
                    s.line_conversations = core.db.list_conversations();
                    s.line_unread_total = core.db.total_unread();
                }
                if s.line_contacts.is_empty() {
                    s.line_contacts = core.list_contacts();
                }
                if !s.line_logged_in {
                    if !s.logged_in {
                        start_line_qr = s.line_qr_png_b64.is_none() && !s.line_qr_busy;
                    } else {
                        init_line = true;
                    }
                }
            } else if platform == PlatformKind::Telegram {
                let tcore = crate::app::telegram_actions::tg_core();
                let api_cfg = tcore.api_config();
                s.tg_api_configured = api_cfg.is_some();
                s.tg_api_id = api_cfg.as_ref().map(|c| c.api_id).unwrap_or(0);
                if s.tg_dialogs.is_empty() {
                    s.tg_folders = tcore.db.list_folders();
                    s.tg_dialogs = tcore.db.list_dialogs();
                    s.tg_unread_total = tcore.db.total_unread();
                    s.tg_deleted_count = tcore.db.deleted_count();
                }
                if !s.tg_logged_in {
                    init_tg = true;
                }
            } else if !s.logged_in && s.qr_image.is_none() && !s.qr_busy {
                start_zalo_qr = true;
            }
            cx.notify();
            (init_line, start_zalo_qr, start_line_qr, init_tg)
        });
    if should_init_line {
        line_restore_session_and_sync(store, cx);
    } else if should_start_line_qr {
        line_start_qr(store, cx);
    } else if should_init_tg {
        crate::app::telegram_actions::restore_session_and_sync(store, cx);
    } else if should_start_zalo_qr {
        crate::app::events::start_qr(store, cx);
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
                let _ = cx.update(|cx| {
                    apply_restored_line_session(store.clone(), s_line, true, cx);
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
                    let accounts = line_core().list_accounts();
                    let (rc, tc) = line_core().recalled_and_trash_counts();
                    store.update(cx, |s, cx| {
                        let was_any = s.logged_in || s.line_logged_in;
                        s.line_logged_in = true;
                        s.line_bridge_online = true;
                        s.line_has_e2ee_keys = has_e2ee;
                        s.line_accounts = accounts;
                        s.line_recalled_count = rc;
                        s.line_trash_count = tc;
                        s.line_profile = Some(prof);
                        s.line_qr_busy = false;
                        s.line_qr_session = None;
                        s.line_qr_png_b64 = None;
                        s.line_qr_pin.clear();
                        s.active_platform = PlatformKind::Line;
                        s.line_status_msg = if has_e2ee {
                            "Đã đăng nhập LINE & đồng bộ khoá E2EE thành công!".to_string()
                        } else {
                            "Đã đăng nhập LINE thành công!".to_string()
                        };
                        if !was_any {
                            cx.emit(crate::app::AppEvent::LoggedInChanged(true));
                        }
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
                    let auto_sync_on =
                        crate::app::startup_sync::is_enabled(&store.read(cx).shell_settings);
                    if auto_sync_on {
                        crate::app::startup_sync::trigger_platform_silent_sync(
                            store.clone(),
                            crate::app::startup_sync::SyncPlatform::Line,
                            "line_qr_login",
                            cx,
                        );
                    } else {
                        line_sync_conversations(store.clone(), cx);
                    }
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
                let (recalled_cnt, trash_cnt) = line_core().recalled_and_trash_counts();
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
                        s.line_recalled_count = recalled_cnt;
                        s.line_trash_count = trash_cnt;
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
    let cached = line_core().db.messages_for(&chat_id, 200);
    line_core().db.mark_conversation_read(&chat_id);
    let unread = line_core().db.total_unread();
    let cached_for_media = cached.clone();
    let (recalled_cnt, trash_cnt) = line_core().recalled_and_trash_counts();
    let is_group_chat = chat_id.starts_with('c') || chat_id.starts_with('r');
    let need_members = store.update(cx, |s, cx| {
        let unread_before = s
            .line_conversations
            .iter()
            .find(|c| c.id == chat_id)
            .map(|c| c.unread.max(0) as usize)
            .unwrap_or(0);
        s.line_active_chat = Some(chat_id.clone());
        s.line_pending_attachments.clear();
        s.line_album_open = false;
        s.line_active_album = None;
        s.line_selected_imgs.clear();
        s.line_select_img_mode = false;
        s.line_msg_menu = None;
        s.line_conv_menu = None;
        s.line_media_menu = None;
        s.line_header_menu = None;
        s.line_emoji_open = false;
        s.line_attach_menu_open = false;
        s.line_capture_menu_open = false;
        s.line_new_chat_open = false;
        s.line_chat_search_open = false;
        s.line_chat_search_q.clear();
        s.line_chat_search_idx = 0;
        s.line_unread_divider_count = unread_before;
        s.line_scroll_seq = s.line_scroll_seq.wrapping_add(1);
        s.line_messages = cached;
        s.line_recalled_count = recalled_cnt;
        s.line_trash_count = trash_cnt;
        for c in &mut s.line_conversations {
            if c.id == chat_id {
                c.unread = 0;
            }
        }
        s.line_unread_total = unread;
        let need_m = is_group_chat && s.line_members_chat_id != chat_id;
        if !is_group_chat {
            s.line_members_chat_id.clear();
            s.line_group_members.clear();
        }
        cx.notify();
        need_m
    });
    prefetch_line_chat_media(store.clone(), chat_id.clone(), cached_for_media, cx);
    if need_members {
        let st_mem = store.clone();
        let cid_mem = chat_id.clone();
        cx.spawn(async move |cx: &mut AsyncApp| {
            let cid_bg = cid_mem.clone();
            if let Ok(Ok(members)) =
                spawn_bg(async move { line_core().fetch_group_members(&cid_bg).await }).await
            {
                let m_cnt = members.len() as i64;
                if m_cnt > 0 {
                    line_core().set_conversation_member_count(&cid_mem, m_cnt);
                }
                let avs: Vec<(String, String)> = members
                    .iter()
                    .filter(|m| !m.avatar.trim().is_empty())
                    .map(|m| (m.mid.clone(), m.avatar.clone()))
                    .collect();
                let _ = cx.update(|cx| {
                    st_mem.update(cx, |s, cx| {
                        if let Some(c) = s.line_conversations.iter_mut().find(|x| x.id == cid_mem) {
                            if m_cnt > 0 {
                                c.member_count = m_cnt;
                            }
                        }
                        if s.line_active_chat.as_deref() == Some(cid_mem.as_str()) {
                            s.line_members_chat_id = cid_mem.clone();
                            s.line_group_members = members;
                            cx.notify();
                        }
                    });
                    prefetch_line_avatars(st_mem.clone(), avs, cx);
                });
            }
        })
        .detach();
    }

    cx.spawn(async move |cx: &mut AsyncApp| {
        let cid = chat_id.clone();
        let res = spawn_bg(async move { line_core().sync_messages(&cid, 200).await }).await;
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
pub fn prefetch_line_avatars_public(
    store: Entity<AppStore>,
    avatars: Vec<(String, String)>,
    cx: &mut App,
) {
    prefetch_line_avatars(store, avatars, cx);
}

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

fn line_media_inflight() -> &'static std::sync::Mutex<std::collections::HashSet<String>> {
    static SET: OnceLock<std::sync::Mutex<std::collections::HashSet<String>>> = OnceLock::new();
    SET.get_or_init(|| std::sync::Mutex::new(std::collections::HashSet::new()))
}

fn format_line_media_err_short(err: &str) -> String {
    let up = err.to_ascii_uppercase();
    if up.contains("HẾT HẠN") || up.contains("HTTP 404") || up.contains("HTTP 410") {
        "Ảnh đã hết hạn trên LINE".to_string()
    } else if up.contains("HTTP 401") || up.contains("HTTP 403") {
        "Không có quyền tải ảnh".to_string()
    } else if up.contains("TIMED OUT") || up.contains("TIMEOUT") {
        "Hết thời gian tải · Bấm thử lại".to_string()
    } else if up.contains("E2EE") || up.contains("GIẢI MÃ") {
        "Lỗi giải mã ảnh E2EE".to_string()
    } else {
        "Không tải được ảnh · Bấm thử lại".to_string()
    }
}

/// Tải & giải mã nền hình ảnh, ảnh bìa video và sticker cho phòng chat LINE đang mở:
/// - Nạp tức thì (< 1ms) mọi tệp đã có sẵn trong `media-cache/` trên đĩa.
/// - Không cắt cụt ở 60 tin: quét toàn bộ danh sách đang hiển thị (ưu tiên mới nhất trước).
/// - Tải song song tối đa 4 luồng, khử trùng inflight và ghi trạng thái lỗi vào `line_media_failed`
///   để không bao giờ treo vô hạn ở chữ "Đang tải ảnh…".
pub fn prefetch_line_chat_media(
    store: Entity<AppStore>,
    chat_id: String,
    msgs: Vec<line_app::LineMessage>,
    cx: &mut App,
) {
    if msgs.is_empty() {
        return;
    }
    let core = line_core();
    let mut disk_hits: Vec<(String, std::path::PathBuf)> = Vec::new();
    #[derive(Clone)]
    enum MediaJobKind {
        Image,
        VideoThumb,
        Sticker(String),
    }
    let mut jobs: Vec<(String, String, String, MediaJobKind)> = Vec::new();
    let mut seen_keys = std::collections::HashSet::new();

    {
        let s = store.read(cx);
        for m in msgs.iter().rev() {
            if m.unsent {
                continue;
            }
            let (key, kind) = if m.msg_type == "image"
                && (m.media_url.starts_with("line-e2ee-img://")
                    || m.media_url.starts_with("line-obs://"))
            {
                (m.id.clone(), MediaJobKind::Image)
            } else if m.msg_type == "video"
                && (m.media_url.starts_with("line-e2ee-vid://")
                    || m.media_url.starts_with("line-obs-vid://"))
            {
                (m.id.clone(), MediaJobKind::VideoThumb)
            } else if m.msg_type == "sticker" {
                if let Some(stkid) = m.media_url.strip_prefix("line-stk://") {
                    (format!("stk:{stkid}"), MediaJobKind::Sticker(stkid.to_string()))
                } else {
                    continue;
                }
            } else {
                continue;
            };
            if !seen_keys.insert(key.clone()) || s.line_media_thumbs.contains_key(&key) {
                continue;
            }
            if let Some(existing) = core.existing_cached_media_path(&m.msg_type, &m.id, &m.media_url) {
                disk_hits.push((key, existing));
                continue;
            }
            if s.line_media_failed.contains_key(&key) {
                continue;
            }
            jobs.push((key, m.id.clone(), m.media_url.clone(), kind));
        }
    }

    if !disk_hits.is_empty() {
        store.update(cx, |s, cx| {
            for (k, p) in disk_hits {
                s.line_media_failed.remove(&k);
                s.line_media_thumbs.insert(k, p);
            }
            cx.notify();
        });
    }
    if jobs.is_empty() {
        return;
    }

    cx.spawn(async move |cx: &mut AsyncApp| {
        let (tx, mut rx) =
            tokio::sync::mpsc::unbounded_channel::<(String, Result<std::path::PathBuf, String>)>();
        let sem = std::sync::Arc::new(tokio::sync::Semaphore::new(4));
        let mut dispatched = 0usize;

        for (key, mid, murl, kind) in jobs {
            let claimed = line_media_inflight()
                .lock()
                .map(|mut g| g.insert(key.clone()))
                .unwrap_or(false);
            if !claimed {
                continue;
            }
            dispatched += 1;
            let sem_c = std::sync::Arc::clone(&sem);
            let tx_c = tx.clone();
            let key_c = key.clone();
            spawn_bg(async move {
                let _permit = sem_c.acquire_owned().await;
                let res = match kind {
                    MediaJobKind::Image => {
                        line_core()
                            .cache_message_image_preview_jpg(&mid, &murl)
                            .await
                    }
                    MediaJobKind::VideoThumb => {
                        line_core().cache_video_thumb_jpg(&mid, &murl).await
                    }
                    MediaJobKind::Sticker(stkid) => {
                        line_core().cache_sticker_png(&stkid).await
                    }
                };
                if let Ok(mut g) = line_media_inflight().lock() {
                    g.remove(&key_c);
                }
                let _ = tx_c.send((key_c, res));
            });
        }
        drop(tx);
        if dispatched == 0 {
            return;
        }
        while let Some((key, res)) = rx.recv().await {
            let still_same_or_gallery = store.read_with(cx, |s, _| {
                s.line_active_chat.as_deref() == Some(chat_id.as_str())
                    || s.line_media_gallery_open
            });
            let _ = cx.update(|cx| {
                store.update(cx, |s, cx| {
                    match res {
                        Ok(path) => {
                            s.line_media_failed.remove(&key);
                            s.line_media_thumbs.insert(key, path);
                        }
                        Err(err) => {
                            s.line_media_failed
                                .insert(key, format_line_media_err_short(&err));
                        }
                    }
                    if still_same_or_gallery {
                        cx.notify();
                    }
                });
            });
        }
    })
    .detach();
}

/// Thử tải lại 1 ảnh/thumbnail video LINE khi người dùng bấm vào ô bị lỗi.
pub fn line_retry_media_thumb(
    store: Entity<AppStore>,
    msg_id: String,
    media_url: String,
    is_video: bool,
    cx: &mut App,
) {
    let key = msg_id.clone();
    store.update(cx, |s, cx| {
        s.line_media_failed.remove(&key);
        cx.notify();
    });
    cx.spawn(async move |cx: &mut AsyncApp| {
        let mid = msg_id.clone();
        let murl = media_url.clone();
        let res = spawn_bg(async move {
            if is_video {
                line_core().cache_video_thumb_jpg(&mid, &murl).await
            } else {
                line_core()
                    .cache_message_image_preview_jpg(&mid, &murl)
                    .await
            }
        })
        .await;
        let _ = cx.update(|cx| {
            store.update(cx, |s, cx| {
                match res {
                    Ok(Ok(path)) => {
                        s.line_media_failed.remove(&msg_id);
                        s.line_media_thumbs.insert(msg_id, path);
                    }
                    Ok(Err(err)) => {
                        let short = format_line_media_err_short(&err);
                        s.line_media_failed.insert(msg_id, short.clone());
                        s.show_toast(short, true, cx);
                    }
                    Err(e) => {
                        s.line_media_failed
                            .insert(msg_id, "Không tải được ảnh · Bấm thử lại".to_string());
                        s.show_toast(format!("Lỗi tải lại ảnh LINE: {e}"), true, cx);
                    }
                }
                cx.notify();
            });
        });
    })
    .detach();
}

/// Mở xem ảnh LINE ở độ phân giải gốc ngay trong **Lightbox nội bộ** của DPChat (hỗ trợ zoom, xoay, lướt ảnh, lưu `.jpg`).
pub fn line_open_message_image_full(
    store: Entity<AppStore>,
    msg_id: String,
    media_url: String,
    cx: &mut App,
) {
    let (existing_items, clicked_ts): (Vec<(String, std::path::PathBuf, i64)>, i64) = {
        let s = store.read(cx);
        let clicked_ts = s
            .line_messages
            .iter()
            .find(|m| m.id == msg_id)
            .map(|m| m.ts)
            .unwrap_or(0);
        let list = s
            .line_messages
            .iter()
            .filter(|m| m.msg_type == "image" && !m.unsent)
            .filter_map(|m| {
                s.line_media_thumbs
                    .get(&m.id)
                    .cloned()
                    .map(|p| (m.id.clone(), p, m.ts))
            })
            .collect();
        (list, clicked_ts)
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
                        for (id, p, ts) in &existing_items {
                            let mut it = if id == &msg_id {
                                target_idx = lb_items.len();
                                found = true;
                                LightboxItem::photo(full_str.clone())
                            } else {
                                LightboxItem::photo(p.to_string_lossy().to_string())
                            };
                            it.msg_id = id.clone();
                            it.ts = *ts;
                            lb_items.push(it);
                        }
                        if !found {
                            target_idx = lb_items.len();
                            let mut it = LightboxItem::photo(full_str);
                            it.msg_id = msg_id.clone();
                            it.ts = clicked_ts;
                            lb_items.push(it);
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
                let full_str = path.to_string_lossy().to_string();
                let _ = cx.update(|cx| {
                    store.update(cx, |s, cx| {
                        let thumb_str = s
                            .line_media_thumbs
                            .get(&msg_id)
                            .map(|p| p.to_string_lossy().to_string())
                            .unwrap_or_default();
                        let clicked_ts = s
                            .line_messages
                            .iter()
                            .find(|m| m.id == msg_id)
                            .map(|m| m.ts)
                            .unwrap_or(0);
                        let mut lb_items: Vec<LightboxItem> = Vec::new();
                        let mut target_idx = 0usize;
                        let mut inserted_target = false;
                        for m in &s.line_messages {
                            if m.id == msg_id {
                                target_idx = lb_items.len();
                                inserted_target = true;
                                let mut it =
                                    LightboxItem::media(full_str.clone(), thumb_str.clone(), true);
                                it.msg_id = m.id.clone();
                                it.ts = m.ts;
                                lb_items.push(it);
                            } else if m.msg_type == "image" {
                                if let Some(p) = s.line_media_thumbs.get(&m.id) {
                                    let mut it =
                                        LightboxItem::photo(p.to_string_lossy().to_string());
                                    it.msg_id = m.id.clone();
                                    it.ts = m.ts;
                                    lb_items.push(it);
                                }
                            }
                        }
                        if !inserted_target {
                            target_idx = lb_items.len();
                            let mut it = LightboxItem::media(full_str, thumb_str, true);
                            it.msg_id = msg_id.clone();
                            it.ts = clicked_ts;
                            lb_items.push(it);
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
    line_send_text_with_mentions(store, text, Vec::new(), cx);
}

/// Gửi tin nhắn chữ kèm danh sách `@mention` (`@Tên` / `@Tất cả`) sang hội thoại LINE đang mở.
pub fn line_send_text_with_mentions(
    store: Entity<AppStore>,
    text: String,
    mentions: Vec<line_app::LineMentionTarget>,
    cx: &mut App,
) {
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
        let m_list = mentions;
        let res = spawn_bg(async move {
            line_core()
                .send_text_with_mentions(&cid, &txt, rid.as_deref(), &m_list)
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
        s.line_album_failed.clear();
        s.line_album_downloading = false;
        s.line_has_e2ee_keys = false;
        s.line_media_thumbs.clear();
        s.line_media_failed.clear();
        s.line_video_loading.clear();
        s.line_selected_imgs.clear();
        s.line_recalled_msgs.clear();
        s.line_trashed_msgs.clear();
        s.line_recalled_count = 0;
        s.line_trash_count = 0;
        s.line_status_msg = "Đã đăng xuất LINE".to_string();
        s.show_toast("Đã đăng xuất LINE", false, cx);
        if !s.logged_in {
            cx.emit(crate::app::AppEvent::LoggedInChanged(false));
        }
        cx.notify();
    });
}

/// Quét lại mã QR 1 lần (vẫn giữ nguyên `certificate` thiết bị) để điện thoại chuyển bộ khoá E2EE sang DPChat.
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
                    .unwrap_or("dpchat.jpg")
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

/// Chụp ảnh vùng chọn trên màn hình (mặc định ẩn cửa sổ DPChat), tự copy clipboard và thêm vào thanh xem trước LINE.
pub fn line_capture_and_send_screenshot(store: Entity<AppStore>, cx: &mut App) {
    line_capture_screenshot(
        store,
        crate::system::screenshot::CaptureMode::Region,
        true,
        cx,
    );
}

/// Chụp ảnh vùng chọn trên màn hình với tuỳ chọn `hide_window` (ẩn hoặc giữ nguyên cửa sổ DPChat).
pub fn line_capture_and_send_screenshot_mode(
    store: Entity<AppStore>,
    hide_window: bool,
    cx: &mut App,
) {
    line_capture_screenshot(
        store,
        crate::system::screenshot::CaptureMode::Region,
        hide_window,
        cx,
    );
}

/// Chụp ảnh màn hình đa chế độ (kéo chuột crop vùng chọn / 1 màn hình / tất cả màn hình),
/// tự động sao chép vào Clipboard và đưa vào thanh xem trước chờ gửi của LINE.
pub fn line_capture_screenshot(
    store: Entity<AppStore>,
    mode: crate::system::screenshot::CaptureMode,
    hide_window: bool,
    cx: &mut App,
) {
    let Some(chat_id) = store.read(cx).line_active_chat.clone() else {
        return;
    };
    store.update(cx, |s, cx| {
        s.line_capture_menu_open = false;
        cx.notify();
    });
    let hwnd = crate::system::screenshot::capture_active_window_hwnd();
    cx.spawn(async move |cx: &mut AsyncApp| {
        let cap = spawn_bg(async move {
            tokio::task::spawn_blocking(move || {
                let outcome =
                    crate::system::screenshot::capture_screen(mode, hide_window, hwnd)?;
                match outcome {
                    crate::system::screenshot::CaptureOutcome::Captured(shot) => {
                        let copied = crate::app::copy_image_to_clipboard(
                            &[],
                            shot.width as usize,
                            shot.height as usize,
                            shot.rgba,
                        );
                        Ok::<Option<(PathBuf, bool)>, String>(Some((
                            PathBuf::from(shot.path),
                            copied,
                        )))
                    }
                    crate::system::screenshot::CaptureOutcome::Cancelled => Ok(None),
                }
            })
            .await
            .map_err(|e| format!("Lỗi luồng chụp màn hình: {e}"))?
        })
        .await;

        match cap {
            Ok(Ok(Some((path, copied)))) => {
                let _ = cx.update(|cx| {
                    if store.read(cx).line_active_chat.as_deref() == Some(chat_id.as_str()) {
                        line_queue_pending_files(store.clone(), vec![path], cx);
                        store.update(cx, |s, cx| {
                            let msg = if copied {
                                "Đã chụp màn hình (copy Clipboard) & thêm vào khung chat LINE"
                            } else {
                                "Đã chụp màn hình & thêm vào khung chat LINE"
                            };
                            s.show_toast(msg, false, cx);
                        });
                    }
                });
            }
            Ok(Ok(None)) => {}
            Ok(Err(err)) => {
                let _ = cx.update(|cx| {
                    store.update(cx, |s, cx| s.show_toast(err, true, cx));
                });
            }
            Err(e) => {
                let _ = cx.update(|cx| {
                    store.update(cx, |s, cx| {
                        s.show_toast(format!("Lỗi chụp màn hình: {e}"), true, cx);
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

/// Đóng trình xem Album ảnh LINE quay lại khung chat và giải phóng danh sách ảnh Album khỏi RAM.
pub fn line_close_albums(store: Entity<AppStore>, cx: &mut App) {
    store.update(cx, |s, cx| {
        s.line_album_open = false;
        s.line_active_album = None;
        s.line_album_photos.clear();
        s.line_album_thumbs.clear();
        s.line_album_failed.clear();
        cx.notify();
    });
}

/// Quay lại danh sách Album từ màn hình xem chi tiết ảnh trong 1 Album.
pub fn line_back_to_album_list(store: Entity<AppStore>, cx: &mut App) {
    store.update(cx, |s, cx| {
        s.line_active_album = None;
        s.line_album_photos.clear();
        s.line_album_thumbs.clear();
        s.line_album_failed.clear();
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

        // Nạp tức thì các ảnh Album đã có trên đĩa rồi tải song song 4 luồng toàn bộ ảnh còn lại (không cắt 30 ảnh).
        let core = line_core();
        let mut disk_hits: Vec<(String, std::path::PathBuf)> = Vec::new();
        let mut net_jobs: Vec<line_app::LineAlbumPhoto> = Vec::new();
        for photo in photos_for_thumbs.into_iter().filter(|p| !p.is_video) {
            if let Some(existing) = core.existing_album_photo_path(&album_id, &photo.oid) {
                disk_hits.push((photo.oid.clone(), existing));
            } else {
                net_jobs.push(photo);
            }
        }
        if !disk_hits.is_empty() {
            let _ = cx.update(|cx| {
                store.update(cx, |s, cx| {
                    for (oid_k, p) in disk_hits {
                        s.line_album_failed.remove(&oid_k);
                        s.line_album_thumbs.insert(oid_k, p);
                    }
                    cx.notify();
                });
            });
        }
        if net_jobs.is_empty() {
            return;
        }

        let (tx, mut rx) =
            tokio::sync::mpsc::unbounded_channel::<(String, Result<std::path::PathBuf, String>)>();
        let sem = std::sync::Arc::new(tokio::sync::Semaphore::new(4));
        for photo in net_jobs {
            let sem_c = std::sync::Arc::clone(&sem);
            let tx_c = tx.clone();
            let cid_p = chat_id.clone();
            let aid_p = album_id.clone();
            let oid_key = photo.oid.clone();
            spawn_bg(async move {
                let _permit = sem_c.acquire_owned().await;
                let res = line_core()
                    .cache_album_photo_jpg(&cid_p, &aid_p, &photo)
                    .await;
                let _ = tx_c.send((oid_key, res));
            });
        }
        drop(tx);

        while let Some((oid_key, res)) = rx.recv().await {
            let still_same = store.read_with(cx, |s, _| {
                s.line_active_album
                    .as_ref()
                    .is_some_and(|a| a.album_id == album_id)
            });
            if !still_same {
                break;
            }
            let _ = cx.update(|cx| {
                store.update(cx, |s, cx| {
                    match res {
                        Ok(path) => {
                            s.line_album_failed.remove(&oid_key);
                            s.line_album_thumbs.insert(oid_key, path);
                        }
                        Err(err) => {
                            s.line_album_failed
                                .insert(oid_key, format_line_media_err_short(&err));
                        }
                    }
                    cx.notify();
                });
            });
        }
    })
    .detach();
}

/// Thử tải lại 1 ảnh Album LINE bị lỗi khi người dùng bấm trực tiếp vào ô ảnh.
pub fn line_retry_album_photo(
    store: Entity<AppStore>,
    photo: line_app::LineAlbumPhoto,
    cx: &mut App,
) {
    let Some(album) = store.read(cx).line_active_album.clone() else {
        return;
    };
    let oid = photo.oid.clone();
    store.update(cx, |s, cx| {
        s.line_album_failed.remove(&oid);
        cx.notify();
    });
    let chat_id = album.chat_id;
    let album_id = album.album_id;
    cx.spawn(async move |cx: &mut AsyncApp| {
        let oid_c = photo.oid.clone();
        let res = spawn_bg(async move {
            line_core()
                .cache_album_photo_jpg(&chat_id, &album_id, &photo)
                .await
        })
        .await;
        let _ = cx.update(|cx| {
            store.update(cx, |s, cx| {
                match res {
                    Ok(Ok(path)) => {
                        s.line_album_failed.remove(&oid_c);
                        s.line_album_thumbs.insert(oid_c, path);
                    }
                    Ok(Err(err)) => {
                        s.line_album_failed
                            .insert(oid_c, format_line_media_err_short(&err));
                    }
                    Err(_) => {
                        s.line_album_failed
                            .insert(oid_c, "Không tải được ảnh · Bấm thử lại".to_string());
                    }
                }
                cx.notify();
            });
        });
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
            let need_trash_tab = store.read_with(cx, |s, _| s.line_rail_tab == 4);
            let res = spawn_bg(async move {
                let core = line_core();
                let batch = core.poll_operations().await?;
                if batch.incoming.is_empty() && batch.unsent_ids.is_empty() {
                    return Ok::<_, String>((batch, None, (0i64, 0i64), None, None));
                }
                let refreshed_convs =
                    (!batch.unsent_ids.is_empty()).then(|| core.db.list_conversations());
                let counts = if !batch.unsent_ids.is_empty() {
                    core.recalled_and_trash_counts()
                } else {
                    (0, 0)
                };
                let (recalled_list, trashed_list) = if !batch.unsent_ids.is_empty() && need_trash_tab
                {
                    (
                        Some(core.list_recalled_messages(200)),
                        Some(core.list_trashed_messages(200)),
                    )
                } else {
                    (None, None)
                };
                Ok((batch, refreshed_convs, counts, recalled_list, trashed_list))
            })
            .await;
            match res {
                Ok(Ok((batch, refreshed_convs, (rc, tc), recalled_list, trashed_list)))
                    if !batch.incoming.is_empty() || !batch.unsent_ids.is_empty() =>
                {
                    let incoming_msgs = batch.incoming;
                    let unsent_ids = batch.unsent_ids;
                    let active_for_prefetch = store.read_with(cx, |s, _| s.line_active_chat.clone());
                    let msgs_for_prefetch = incoming_msgs.clone();
                    let _ = cx.update(|cx| {
                        store.update(cx, |s, cx| {
                            // 1. Áp dụng ngay các tin nhắn vừa bị thu hồi/xoá (`op 132 / 133`) lên khung chat đang mở
                            if !unsent_ids.is_empty() {
                                for uid in &unsent_ids {
                                    if let Some(m) = s.line_messages.iter_mut().find(|x| &x.id == uid) {
                                        if m.orig_text.trim().is_empty() && !m.unsent {
                                            m.orig_text = m.text.clone();
                                            m.orig_msg_type = m.msg_type.clone();
                                            m.orig_media_url = m.media_url.clone();
                                        }
                                        m.unsent = true;
                                        m.msg_type = "text".into();
                                        m.text = "[Tin nhắn đã thu hồi]".into();
                                        m.media_url.clear();
                                    }
                                }
                                if let Some(convs) = refreshed_convs {
                                    s.line_conversations = convs;
                                }
                                s.line_recalled_count = rc;
                                s.line_trash_count = tc;
                                if s.line_rail_tab == 4 {
                                    if let Some(rl) = recalled_list {
                                        s.line_recalled_msgs = rl;
                                    }
                                    if let Some(tl) = trashed_list {
                                        s.line_trashed_msgs = tl;
                                    }
                                }
                            }
                            // 2. Áp dụng các tin nhắn mới đến (`op 25 / 26`)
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
                                if !m.mine
                                    && s.shell_settings.notifications
                                    && s.shell_settings.line_notifications
                                {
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
                        if !msgs_for_prefetch.is_empty() {
                            if let Some(acid) = active_for_prefetch {
                                prefetch_line_chat_media(store.clone(), acid, msgs_for_prefetch, cx);
                            }
                        }
                        for m in &incoming_msgs {
                            if !m.mine && !m.text.trim().is_empty() {
                                crate::app::translate::maybe_auto_translate(
                                    store.clone(),
                                    &format!("line:{}", m.chat_id),
                                    crate::app::translate::line_msg_key(&m.id),
                                    m.text.clone(),
                                    cx,
                                );
                            }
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

/// Tải & giải mã tin nhắn thoại LINE (`.m4a`) rồi phát trực tiếp ngay trong DPChat (không mở app ngoài).
pub fn line_play_voice(store: Entity<AppStore>, msg_id: String, media_url: String, cx: &mut App) {
    let voice_key = format!("line-voice:{msg_id}");
    if store.read(cx).playing_voice_url.as_deref() == Some(voice_key.as_str()) {
        crate::system::sound::stop_preview();
        store.update(cx, |s, cx| {
            s.playing_voice_url = None;
            s.playing_voice_started_at = None;
            cx.notify();
        });
        return;
    }
    cx.spawn(async move |cx: &mut AsyncApp| {
        let mid_bg = msg_id.clone();
        let res = spawn_bg(async move {
            line_core().cache_voice_m4a(&mid_bg, &media_url).await
        })
        .await;
        match res {
            Ok(Ok(path)) => {
                let _ = cx.update(|cx| {
                    crate::app::play_or_toggle_local_voice(store.clone(), voice_key, path, cx);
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
                        s.show_toast(format!("Lỗi phát thoại LINE: {e}"), true, cx)
                    });
                });
            }
        }
    })
    .detach();
}

/// Hoàn tất ghi âm micro, nén `.m4a` và gửi tin nhắn thoại E2EE lên phòng chat LINE đang mở.
pub fn line_finish_and_send_voice(store: Entity<AppStore>, cx: &mut App) {
    let Some(chat_id) = store.read(cx).line_active_chat.clone() else {
        crate::app::cancel_voice_recording(store, cx);
        return;
    };
    store.update(cx, |s, cx| {
        s.voice_rec_sending = true;
        s.show_toast("Đang nén & gửi tin nhắn thoại (E2EE) sang LINE…", false, cx);
        cx.notify();
    });
    cx.spawn(async move |cx: &mut AsyncApp| {
        let cid = chat_id.clone();
        let res = spawn_bg(async move {
            let rec = tokio::task::spawn_blocking(crate::system::voice_recorder::finish_recording)
                .await
                .map_err(|e| format!("Lỗi luồng ghi âm: {e}"))??;
            let wav = rec.wav_path.clone();
            let dur = rec.duration_ms as i64;
            let m4a = tokio::task::spawn_blocking(move || {
                crate::system::voice_recorder::encode_m4a(&wav)
            })
            .await
            .map_err(|e| format!("Lỗi nén .m4a: {e}"))??;
            let bytes = std::fs::read(&m4a)
                .map_err(|e| format!("Không đọc được tệp thoại .m4a: {e}"))?;
            let _ = std::fs::remove_file(&rec.wav_path);
            let _ = std::fs::remove_file(&m4a);
            line_core().send_voice_m4a(&cid, &bytes, dur).await
        })
        .await;
        let _ = cx.update(|cx| {
            store.update(cx, |s, cx| {
                s.voice_rec_target = None;
                s.voice_rec_sending = false;
                match res {
                    Ok(Ok((msg, _cache_p))) => {
                        if s.line_active_chat.as_deref() == Some(chat_id.as_str())
                            && !s.line_messages.iter().any(|m| m.id == msg.id)
                        {
                            s.line_messages.push(msg.clone());
                            s.line_scroll_seq = s.line_scroll_seq.wrapping_add(1);
                        }
                        if let Some(c) = s.line_conversations.iter_mut().find(|x| x.id == chat_id) {
                            c.last_text = msg.text.clone();
                            c.last_ts = msg.ts;
                        }
                        s.show_toast("Đã gửi tin nhắn thoại sang LINE!", false, cx);
                    }
                    Ok(Err(err)) => s.show_toast(err, true, cx),
                    Err(e) => s.show_toast(format!("Gửi tin nhắn thoại LINE lỗi: {e}"), true, cx),
                }
                cx.notify();
            });
        });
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
                            if m.orig_text.trim().is_empty() && !m.unsent {
                                m.orig_text = m.text.clone();
                                m.orig_msg_type = m.msg_type.clone();
                                m.orig_media_url = m.media_url.clone();
                            }
                            m.unsent = true;
                            m.msg_type = "text".into();
                            m.text = "[Tin nhắn đã thu hồi]".into();
                            m.media_url.clear();
                        }
                        let (rc, tc) = line_core().recalled_and_trash_counts();
                        s.line_conversations = line_core().db.list_conversations();
                        s.line_recalled_count = rc;
                        s.line_trash_count = tc;
                        if s.line_rail_tab == 4 {
                            s.line_recalled_msgs = line_core().list_recalled_messages(200);
                            s.line_trashed_msgs = line_core().list_trashed_messages(200);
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
        let res = spawn_bg(async move { line_core().load_older_messages(&cid, 100).await }).await;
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
                let avs: Vec<(String, String)> = list
                    .iter()
                    .filter(|c| !c.avatar.trim().is_empty())
                    .map(|c| (c.mid.clone(), c.avatar.clone()))
                    .collect();
                let _ = cx.update(|cx| {
                    store.update(cx, |s, cx| {
                        s.line_contacts = list;
                        cx.notify();
                    });
                    prefetch_line_avatars(store.clone(), avs, cx);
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
        member_count: 0,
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
        s.line_media_gallery_items.clear();
        cx.notify();
    });
}

pub fn line_open_group_members(store: Entity<AppStore>, cx: &mut App) {
    let Some(chat_id) = store.read(cx).line_active_chat.clone() else {
        return;
    };
    let already_loaded = store.update(cx, |s, cx| {
        s.line_album_open = false;
        s.line_media_gallery_open = false;
        s.line_members_open = true;
        let same = s.line_members_chat_id == chat_id && !s.line_group_members.is_empty();
        if !same {
            s.line_group_members.clear();
        }
        cx.notify();
        same
    });
    if already_loaded {
        return;
    }
    cx.spawn(async move |cx: &mut AsyncApp| {
        let cid_bg = chat_id.clone();
        let res = spawn_bg(async move { line_core().fetch_group_members(&cid_bg).await }).await;
        match res {
            Ok(Ok(members)) => {
                let m_cnt = members.len() as i64;
                if m_cnt > 0 {
                    line_core().set_conversation_member_count(&chat_id, m_cnt);
                }
                let avs: Vec<(String, String)> = members
                    .iter()
                    .filter(|m| !m.avatar.trim().is_empty())
                    .map(|m| (m.mid.clone(), m.avatar.clone()))
                    .collect();
                let cid_done = chat_id.clone();
                let _ = cx.update(|cx| {
                    store.update(cx, |s, cx| {
                        if let Some(c) = s.line_conversations.iter_mut().find(|x| x.id == cid_done) {
                            if m_cnt > 0 {
                                c.member_count = m_cnt;
                            }
                        }
                        s.line_members_chat_id = cid_done;
                        s.line_group_members = members;
                        cx.notify();
                    });
                    prefetch_line_avatars(store.clone(), avs, cx);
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
        let (count, first_err) = spawn_bg(async move {
            let mut ok = 0usize;
            let mut first_err: Option<String> = None;
            for p in paths.into_iter().take(20) {
                let fname = p
                    .file_name()
                    .and_then(|s| s.to_str())
                    .unwrap_or("photo.jpg")
                    .to_string();
                match std::fs::read(&p) {
                    Ok(bytes) => {
                        match line_core()
                            .upload_album_photo(&alb_c.chat_id, &alb_c.album_id, &bytes, &fname)
                            .await
                        {
                            Ok(_) => ok += 1,
                            Err(e) => {
                                if first_err.is_none() {
                                    first_err = Some(e);
                                }
                            }
                        }
                    }
                    Err(e) => {
                        if first_err.is_none() {
                            first_err = Some(format!("Không đọc được ảnh {fname}: {e}"));
                        }
                    }
                }
            }
            (ok, first_err)
        })
        .await
        .unwrap_or((0, Some("Tác vụ tải ảnh Album bị gián đoạn".into())));
        let _ = cx.update(|cx| {
            store.update(cx, |s, cx| {
                let msg = if count > 0 {
                    format!("Đã thêm {count} ảnh vào Album '{}'", alb.title)
                } else if let Some(err) = first_err {
                    err
                } else {
                    format!("Không thể thêm ảnh vào Album '{}'", alb.title)
                };
                s.show_toast(msg, count == 0, cx);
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
    let target_oid = photo.oid.clone();
    let target_ts = photo.shot_time;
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
                let video_str = path.to_string_lossy().to_string();
                let _ = cx.update(|cx| {
                    store.update(cx, |s, cx| {
                        let thumb_str = s
                            .line_album_thumbs
                            .get(&target_oid)
                            .map(|p| p.to_string_lossy().to_string())
                            .unwrap_or_default();
                        let mut lb_items: Vec<LightboxItem> = Vec::new();
                        let mut target_idx = 0usize;
                        let mut found = false;
                        for p in &s.line_album_photos {
                            if p.oid == target_oid {
                                target_idx = lb_items.len();
                                found = true;
                                let mut it = LightboxItem::media(
                                    video_str.clone(),
                                    thumb_str.clone(),
                                    true,
                                );
                                it.msg_id = p.oid.clone();
                                it.ts = p.shot_time;
                                lb_items.push(it);
                            } else if !p.is_video {
                                if let Some(tp) = s.line_album_thumbs.get(&p.oid) {
                                    let mut it =
                                        LightboxItem::photo(tp.to_string_lossy().to_string());
                                    it.msg_id = p.oid.clone();
                                    it.ts = p.shot_time;
                                    lb_items.push(it);
                                }
                            }
                        }
                        if !found {
                            target_idx = lb_items.len();
                            let mut it = LightboxItem::media(video_str, thumb_str, true);
                            it.msg_id = target_oid;
                            it.ts = target_ts;
                            lb_items.push(it);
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
        .unwrap_or_else(|| "Phòng gọi DPChat".to_string());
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

/// Chuyển tab trên thanh Rail khi đang chọn nền tảng LINE:
/// 0 = Tin nhắn, 1 = Danh bạ, 2 = Thông báo, 4 = Tin nhắn thu hồi & Thùng rác.
pub fn line_set_rail_tab(store: Entity<AppStore>, tab: u8, cx: &mut App) {
    let (need_sync_contacts, need_seed_notifs, need_recalled) = store.update(cx, |s, cx| {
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
            tab == 4,
        )
    });
    if need_sync_contacts {
        line_sync_contacts(store.clone(), cx);
    }
    if need_recalled {
        line_refresh_recalled_and_trash(store.clone(), cx);
        crate::app::nuc_vault::pull_recalled_silent(store.clone(), cx);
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

/// Mở ảnh trong Album LINE trực tiếp bằng Lightbox nội bộ của DPChat (hỗ trợ lướt toàn bộ ảnh trong Album).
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
                let mut it = LightboxItem::photo(path.to_string_lossy().to_string());
                it.msg_id = p.oid.clone();
                it.ts = p.shot_time;
                list.push(it);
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

/// Đưa danh sách ảnh / video / tệp vào thanh xem trước chờ gửi của khung chat LINE (tối đa 10 mục).
pub fn line_queue_pending_files(store: Entity<AppStore>, paths: Vec<PathBuf>, cx: &mut App) {
    if paths.is_empty() || store.read(cx).line_active_chat.is_none() {
        return;
    }
    store.update(cx, |s, cx| {
        let mut added = 0usize;
        let mut skipped_dirs = 0usize;
        for p in paths {
            if s.line_pending_attachments.len() >= 10 {
                s.show_toast("Tối đa 10 ảnh/video/tệp trong một lượt gửi LINE", false, cx);
                break;
            }
            if p.is_dir() {
                skipped_dirs += 1;
                continue;
            }
            if !p.is_file() {
                continue;
            }
            let path_str = p.to_string_lossy().to_string();
            if s.line_pending_attachments.iter().any(|x| x.path == path_str) {
                continue;
            }
            let name = p
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or("attachment")
                .to_string();
            let is_image = crate::app::is_image_file_path(&path_str);
            let preview_url = if is_image {
                path_str.clone()
            } else {
                String::new()
            };
            s.line_pending_attachments
                .push(crate::app::types::PendingAttachment {
                    path: path_str,
                    name,
                    preview_url,
                    is_image,
                });
            added += 1;
        }
        if added > 0 {
            cx.notify();
        }
        if skipped_dirs > 0 {
            s.show_toast(
                "Không hỗ trợ dán/kéo thư mục trực tiếp — hãy chọn tệp hoặc nén .zip",
                true,
                cx,
            );
        }
    });
}

/// Xoá một tệp khỏi hàng chờ đính kèm của LINE.
pub fn line_remove_pending_attachment(store: Entity<AppStore>, path: &str, cx: &mut App) {
    store.update(cx, |s, cx| {
        let before = s.line_pending_attachments.len();
        s.line_pending_attachments.retain(|x| x.path != path);
        if s.line_pending_attachments.len() != before {
            cx.notify();
        }
    });
}

/// Xoá toàn bộ tệp đang chờ gửi trong khung chat LINE.
pub fn line_clear_pending_attachments(store: Entity<AppStore>, cx: &mut App) {
    store.update(cx, |s, cx| {
        if !s.line_pending_attachments.is_empty() {
            s.line_pending_attachments.clear();
            cx.notify();
        }
    });
}

/// Đọc ảnh / video / tệp từ Clipboard hệ thống ở luồng nền và đưa vào thanh xem trước chờ gửi của LINE.
pub fn line_paste_clipboard_media(store: Entity<AppStore>, cx: &mut App) {
    let Some(chat_id) = store.read(cx).line_active_chat.clone() else {
        return;
    };
    cx.spawn(async move |cx: &mut AsyncApp| {
        let res = spawn_bg(async move {
            tokio::task::spawn_blocking(crate::app::read_clipboard_media)
                .await
                .ok()
                .flatten()
        })
        .await
        .ok()
        .flatten();
        if let Some(paths) = res {
            if !paths.is_empty() {
                let pb_list: Vec<PathBuf> = paths.into_iter().map(PathBuf::from).collect();
                let _ = cx.update(|cx| {
                    if store.read(cx).line_active_chat.as_deref() == Some(chat_id.as_str()) {
                        line_queue_pending_files(store, pb_list, cx);
                    }
                });
            }
        }
    })
    .detach();
}

/// Gửi đồng thời toàn bộ ảnh / video / tệp đang chờ (nếu có) và nội dung văn bản (nếu có) vào LINE.
pub fn line_send_pending_and_text(
    store: Entity<AppStore>,
    text: String,
    mentions: Vec<line_app::LineMentionTarget>,
    cx: &mut App,
) {
    let pending: Vec<PathBuf> = store.update(cx, |s, cx| {
        let list = s
            .line_pending_attachments
            .drain(..)
            .map(|a| PathBuf::from(a.path))
            .collect::<Vec<_>>();
        if !list.is_empty() {
            cx.notify();
        }
        list
    });
    if !pending.is_empty() {
        line_send_dropped_files(store.clone(), pending, cx);
    }
    if !text.trim().is_empty() {
        line_send_text_with_mentions(store, text, mentions, cx);
    }
}

/// Dán trực tiếp ảnh / video / tệp từ Clipboard Windows (`Ctrl+V`) vào thanh xem trước khung chat LINE.
pub fn line_try_paste_clipboard_image(store: Entity<AppStore>, cx: &mut App) -> bool {
    if store.read(cx).line_active_chat.is_none() {
        return false;
    }
    let Some(paths) = crate::app::read_clipboard_media() else {
        return false;
    };
    if paths.is_empty() {
        return false;
    }
    let pb_list: Vec<PathBuf> = paths.into_iter().map(PathBuf::from).collect();
    line_queue_pending_files(store, pb_list, cx);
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

/// Xoá mềm tin nhắn ở phía máy cục bộ (`line.db` -> chuyển vào Thùng rác LINE)
/// và cập nhật ngay danh sách hội thoại bên trái.
pub fn line_delete_message_local(store: Entity<AppStore>, msg_id: String, cx: &mut App) {
    let core = line_core();
    let _ = core.delete_message_local(&msg_id);
    let convs = core.db.list_conversations();
    let (rc, tc) = core.recalled_and_trash_counts();
    let recalled = core.list_recalled_messages(200);
    let trashed = core.list_trashed_messages(200);
    store.update(cx, |s, cx| {
        s.line_messages.retain(|m| m.id != msg_id);
        s.line_conversations = convs;
        s.line_recalled_count = rc;
        s.line_trash_count = tc;
        s.line_recalled_msgs = recalled;
        s.line_trashed_msgs = trashed;
        s.show_toast("Đã chuyển tin nhắn vào Thùng rác LINE", false, cx);
        cx.notify();
    });
}

/// Làm mới danh sách Tin nhắn thu hồi & Thùng rác LINE từ `line.db`.
pub fn line_refresh_recalled_and_trash(store: Entity<AppStore>, cx: &mut App) {
    let core = line_core();
    let (rc, tc) = core.recalled_and_trash_counts();
    let recalled = core.list_recalled_messages(200);
    let trashed = core.list_trashed_messages(200);
    store.update(cx, |s, cx| {
        s.line_recalled_count = rc;
        s.line_trash_count = tc;
        s.line_recalled_msgs = recalled;
        s.line_trashed_msgs = trashed;
        cx.notify();
    });
}

pub fn line_set_trash_sub_tab(store: Entity<AppStore>, sub_tab: u8, cx: &mut App) {
    store.update(cx, |s, cx| {
        s.line_trash_sub_tab = sub_tab;
        cx.notify();
    });
}

/// Khôi phục tin nhắn LINE từ Thùng rác về lại phòng chat.
pub fn line_restore_message_local(store: Entity<AppStore>, msg_id: String, cx: &mut App) {
    let core = line_core();
    core.restore_message_local(&msg_id);
    let (rc, tc) = core.recalled_and_trash_counts();
    let recalled = core.list_recalled_messages(200);
    let trashed = core.list_trashed_messages(200);
    let active_cid = store.read(cx).line_active_chat.clone();
    let refreshed_active = active_cid.as_deref().map(|cid| core.db.messages_for(cid, 200));
    let prefetch_pair = active_cid.clone().zip(refreshed_active.clone());
    store.update(cx, |s, cx| {
        if let Some(msgs) = refreshed_active {
            s.line_messages = msgs;
        }
        s.line_recalled_count = rc;
        s.line_trash_count = tc;
        s.line_recalled_msgs = recalled;
        s.line_trashed_msgs = trashed;
        s.show_toast("Đã khôi phục tin nhắn LINE từ Thùng rác", false, cx);
        cx.notify();
    });
    if let Some((cid, msgs)) = prefetch_pair {
        prefetch_line_chat_media(store, cid, msgs, cx);
    }
}

/// Xoá vĩnh viễn 1 tin nhắn khỏi Thùng rác cục bộ LINE.
pub fn line_purge_message_local(store: Entity<AppStore>, msg_id: String, cx: &mut App) {
    let core = line_core();
    core.purge_message_local(&msg_id);
    let (rc, tc) = core.recalled_and_trash_counts();
    let recalled = core.list_recalled_messages(200);
    let trashed = core.list_trashed_messages(200);
    store.update(cx, |s, cx| {
        s.line_recalled_count = rc;
        s.line_trash_count = tc;
        s.line_recalled_msgs = recalled;
        s.line_trashed_msgs = trashed;
        s.show_toast("Đã xoá vĩnh viễn tin nhắn khỏi máy", false, cx);
        cx.notify();
    });
}

/// Dọn sạch toàn bộ Thùng rác cục bộ LINE.
pub fn line_clear_trash_local(store: Entity<AppStore>, cx: &mut App) {
    let core = line_core();
    core.clear_trash_local();
    let (rc, tc) = core.recalled_and_trash_counts();
    let recalled = core.list_recalled_messages(200);
    store.update(cx, |s, cx| {
        s.line_recalled_count = rc;
        s.line_trash_count = tc;
        s.line_recalled_msgs = recalled;
        s.line_trashed_msgs.clear();
        s.show_toast("Đã dọn sạch Thùng rác LINE", false, cx);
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

/// Dọn bộ đệm ảnh/video/album cục bộ của LINE (`media-cache`, `album-cache`) trên luồng nền,
/// giữ nguyên hoàn toàn `line.db`, phiên đăng nhập và lịch sử tin nhắn.
pub fn line_clear_media_cache(store: Entity<AppStore>, cx: &mut App) {
    cx.spawn(async move |cx: &mut AsyncApp| {
        let freed_bytes = spawn_bg(async move {
            let line_dir = line_core().line_dir;
            let mut total: u64 = 0;
            for sub in ["media-cache", "album-cache", "avatar-cache"] {
                let p = line_dir.join(sub);
                if p.is_dir() {
                    total = total.saturating_add(dir_size_bytes(&p));
                    let _ = std::fs::remove_dir_all(&p);
                }
            }
            total
        })
        .await
        .unwrap_or(0);
        let mb = (freed_bytes as f64) / (1024.0 * 1024.0);
        let _ = cx.update(|cx| {
            store.update(cx, |s, cx| {
                s.line_media_thumbs.clear();
                s.line_album_thumbs.clear();
                s.show_toast(
                    format!("Đã dọn bộ đệm media LINE (giải phóng {mb:.1} MB, giữ nguyên tin nhắn)"),
                    false,
                    cx,
                );
                cx.notify();
            });
        });
    })
    .detach();
}

fn dir_size_bytes(dir: &std::path::Path) -> u64 {
    let mut sum = 0u64;
    let Ok(rd) = std::fs::read_dir(dir) else {
        return 0;
    };
    for entry in rd.flatten() {
        let p = entry.path();
        if p.is_dir() {
            sum = sum.saturating_add(dir_size_bytes(&p));
        } else if let Ok(md) = entry.metadata() {
            sum = sum.saturating_add(md.len());
        }
    }
    sum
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

/// Mở trực tiếp phòng Keep Memo cá nhân của tài khoản LINE đang đăng nhập.
pub fn line_open_keep_memo(store: Entity<AppStore>, cx: &mut App) {
    let my_mid = line_core()
        .current_session()
        .map(|s| s.mid)
        .filter(|m| !m.trim().is_empty())
        .or_else(|| {
            store
                .read(cx)
                .line_profile
                .as_ref()
                .map(|p| p.mid.clone())
                .filter(|m| !m.trim().is_empty())
        });
    let Some(mid) = my_mid else {
        store.update(cx, |s, cx| {
            s.show_toast("Chưa xác định được tài khoản Keep Memo LINE", true, cx);
        });
        return;
    };
    let conv = line_app::LineConversation {
        id: mid.clone(),
        name: "Keep Memo".to_string(),
        avatar: String::new(),
        is_group: false,
        last_text: "Ghi chú cá nhân, ảnh, video và liên kết của bạn".to_string(),
        last_ts: 0,
        unread: 0,
        pinned: false,
        muted: false,
        hidden: false,
        announced_msg_id: String::new(),
        announced_text: String::new(),
        member_count: 0,
    };
    let core = line_core();
    core.db.upsert_conversations(std::slice::from_ref(&conv));
    let convs = core.db.list_conversations();
    store.update(cx, |s, cx| {
        s.line_conversations = convs;
        s.line_rail_tab = 0;
        s.line_left_tab = 0;
        s.close_popovers();
        cx.notify();
    });
    line_select_chat(store, mid, cx);
}

/// Xuất toàn bộ lịch sử tin nhắn cục bộ của phòng chat LINE đang mở ra tệp `.txt` UTF-8.
pub fn line_export_chat_txt(store: Entity<AppStore>, cx: &mut App) {
    let (chat_id, chat_name, default_dir) = {
        let s = store.read(cx);
        let Some(cid) = s.line_active_chat.clone() else {
            return;
        };
        let cname = s
            .line_conversations
            .iter()
            .find(|c| c.id == cid)
            .map(|c| c.name.clone())
            .unwrap_or_else(|| cid.clone());
        let ddir = if !s.shell_settings.download_dir.trim().is_empty() {
            std::path::PathBuf::from(s.shell_settings.download_dir.trim())
        } else {
            std::env::var_os("USERPROFILE")
                .map(|p| std::path::PathBuf::from(p).join("Downloads"))
                .unwrap_or_else(|| std::path::PathBuf::from("."))
        };
        (cid, cname, ddir)
    };
    let safe_name: String = chat_name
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
    let suggested = format!("LINE_{}.txt", safe_name.trim());
    cx.spawn(async move |cx: &mut AsyncApp| {
        let Some(save_path) =
            crate::app::save_file_dialog_native("Lưu lịch sử hội thoại LINE (.txt)", &default_dir, &suggested)
                .await
        else {
            return;
        };
        let cid_bg = chat_id.clone();
        let title_bg = chat_name.clone();
        let path_bg = save_path.clone();
        let res = spawn_bg(async move {
            let msgs = line_core().db.messages_for(&cid_bg, 50_000);
            let mut out = format!("=== Lịch sử hội thoại LINE: {title_bg} ===\r\n");
            out.push_str(&format!("Tổng số tin nhắn: {}\r\n\r\n", msgs.len()));
            let off = time::UtcOffset::current_local_offset()
                .unwrap_or_else(|_| time::UtcOffset::from_hms(7, 0, 0).unwrap());
            for m in &msgs {
                let ts_str = if m.ts > 0 {
                    time::OffsetDateTime::from_unix_timestamp(m.ts / 1000)
                        .map(|u| {
                            let d = u.to_offset(off);
                            format!(
                                "{:04}-{:02}-{:02} {:02}:{:02}",
                                d.year(),
                                d.month() as u8,
                                d.day(),
                                d.hour(),
                                d.minute()
                            )
                        })
                        .unwrap_or_default()
                } else {
                    String::new()
                };
                let sender = if m.mine {
                    "Bạn"
                } else if !m.sender_name.trim().is_empty() {
                    m.sender_name.as_str()
                } else {
                    title_bg.as_str()
                };
                let body = if m.unsent {
                    "[Tin nhắn đã thu hồi]"
                } else {
                    m.text.as_str()
                };
                out.push_str(&format!("[{ts_str}] {sender}: {body}\r\n"));
            }
            std::fs::write(&path_bg, out.as_bytes())
                .map_err(|e| format!("Không ghi được tệp: {e}"))?;
            Ok::<usize, String>(msgs.len())
        })
        .await;
        let _ = cx.update(|cx| {
            store.update(cx, |s, cx| match res {
                Ok(Ok(n)) => s.show_toast(
                    format!("Đã lưu {n} tin nhắn ra {}", save_path.display()),
                    false,
                    cx,
                ),
                Ok(Err(err)) => s.show_toast(err, true, cx),
                Err(e) => s.show_toast(format!("Lỗi lưu hội thoại: {e}"), true, cx),
            });
        });
    })
    .detach();
}

/// Đảo thứ tự sắp xếp danh sách hội thoại LINE: 0 = Mới nhất, 1 = Chưa đọc lên đầu.
pub fn line_toggle_chat_sort(store: Entity<AppStore>, cx: &mut App) {
    store.update(cx, |s, cx| {
        s.line_chat_sort_mode = if s.line_chat_sort_mode == 0 { 1 } else { 0 };
        let msg = if s.line_chat_sort_mode == 1 {
            "Sắp xếp LINE: Tin chưa đọc lên đầu"
        } else {
            "Sắp xếp LINE: Thời gian mới nhất"
        };
        s.show_toast(msg, false, cx);
        cx.notify();
    });
}

/// Bật/tắt thanh tìm kiếm tin nhắn ngay bên trong phòng chat LINE đang mở.
pub fn line_toggle_chat_search(store: Entity<AppStore>, open: bool, cx: &mut App) {
    store.update(cx, |s, cx| {
        s.line_chat_search_open = open;
        if !open {
            s.line_chat_search_q.clear();
            s.line_chat_search_idx = 0;
        }
        cx.notify();
    });
}

// ==================== PHA 2 (v3.2.0): KÉO-THẢ, QUẢN TRỊ NHÓM, ALBUM & STICKER LINE ====================

/// Gửi nhiều ảnh / video / tệp được kéo–thả từ Windows Explorer vào phòng chat LINE (ưu tiên mã hoá E2EE).
pub fn line_send_dropped_files(store: Entity<AppStore>, paths: Vec<PathBuf>, cx: &mut App) {
    let Some(chat_id) = store.read(cx).line_active_chat.clone() else {
        return;
    };
    let valid: Vec<PathBuf> = paths.into_iter().filter(|p| p.is_file()).collect();
    if valid.is_empty() {
        return;
    }
    let total = valid.len();
    store.update(cx, |s, cx| {
        s.show_toast(
            format!("Đang gửi {total} tệp sang LINE (E2EE)…"),
            false,
            cx,
        );
    });
    cx.spawn(async move |cx: &mut AsyncApp| {
        let cid = chat_id.clone();
        let res = spawn_bg(async move {
            let core = line_core();
            let cache_dir = core.line_dir.join("media-cache");
            let _ = std::fs::create_dir_all(&cache_dir);
            let mut sent_items: Vec<(line_app::LineMessage, Option<PathBuf>)> = Vec::new();
            for path in valid {
                let bytes = std::fs::read(&path)
                    .map_err(|e| format!("Không đọc được tệp {}: {e}", path.display()))?;
                if bytes.is_empty() {
                    continue;
                }
                let fname = path
                    .file_name()
                    .and_then(|s| s.to_str())
                    .unwrap_or("file.bin")
                    .to_string();
                let ext = path
                    .extension()
                    .and_then(|e| e.to_str())
                    .unwrap_or("")
                    .to_ascii_lowercase();
                if matches!(ext.as_str(), "jpg" | "jpeg" | "png" | "webp" | "bmp") {
                    let jpg_bytes = if ext == "jpg" || ext == "jpeg" {
                        bytes
                    } else if let Ok(img) = image::load_from_memory(&bytes) {
                        let mut out = Vec::new();
                        let _ = img
                            .to_rgb8()
                            .write_to(&mut std::io::Cursor::new(&mut out), image::ImageFormat::Jpeg);
                        if out.is_empty() { bytes } else { out }
                    } else {
                        bytes
                    };
                    let msg = core.send_image_bytes(&cid, &jpg_bytes, &fname).await?;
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
                    sent_items.push((msg, Some(cache_p)));
                } else {
                    let is_video = crate::app::is_video_file_path(&path.to_string_lossy());
                    let msg = core
                        .send_file_or_video_bytes(&cid, is_video, &bytes, &fname, None)
                        .await?;
                    sent_items.push((msg, None));
                }
            }
            Ok::<_, String>(sent_items)
        })
        .await;
        let _ = cx.update(|cx| {
            store.update(cx, |s, cx| match res {
                Ok(Ok(sent_items)) => {
                    let count = sent_items.len();
                    for (msg, cache_opt) in sent_items {
                        if let Some(cp) = cache_opt {
                            s.line_media_thumbs.insert(msg.id.clone(), cp);
                        }
                        if s.line_active_chat.as_deref() == Some(chat_id.as_str())
                            && !s.line_messages.iter().any(|m| m.id == msg.id)
                        {
                            s.line_messages.push(msg.clone());
                            s.line_scroll_seq = s.line_scroll_seq.wrapping_add(1);
                        }
                        if let Some(c) = s.line_conversations.iter_mut().find(|x| x.id == chat_id) {
                            c.last_text = msg.text.clone();
                            c.last_ts = msg.ts;
                        }
                    }
                    s.show_toast(format!("Đã gửi {count} tệp lên LINE thành công!"), false, cx);
                    cx.notify();
                }
                Ok(Err(err)) => s.show_toast(err, true, cx),
                Err(e) => s.show_toast(format!("Lỗi gửi tệp kéo–thả LINE: {e}"), true, cx),
            });
        });
    })
    .detach();
}

/// Nạp danh sách Sticker gần đây và tải trước PNG (tối đa 4 luồng) cho tab gói Sticker đang chọn.
pub fn line_load_sticker_picker(store: Entity<AppStore>, tab_idx: usize, cx: &mut App) {
    let core = line_core();
    let recent = core.list_recent_stickers(24);
    let mut ids_to_check: Vec<String> = Vec::new();
    if tab_idx == 1 {
        for it in &recent {
            ids_to_check.push(it.stk_id.clone());
        }
    } else if tab_idx >= 2 {
        if let Some(pack) = line_app::DEFAULT_LINE_STICKER_PACKS.get(tab_idx - 2) {
            for sid in pack.stk_ids {
                ids_to_check.push((*sid).to_string());
            }
        }
    }
    let mut disk_hits: Vec<(String, PathBuf)> = Vec::new();
    let mut to_dl: Vec<String> = Vec::new();
    let existing: HashSet<String> = store.read(cx).line_sticker_thumbs.keys().cloned().collect();
    for sid in ids_to_check {
        if existing.contains(&sid) {
            continue;
        }
        if let Some(p) = core.existing_cached_sticker_path(&sid) {
            disk_hits.push((sid, p));
        } else {
            let mut inf = line_stk_inflight()
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            if inf.insert(sid.clone()) {
                to_dl.push(sid);
            }
        }
    }
    store.update(cx, |s, cx| {
        s.line_recent_stickers = recent;
        for (sid, p) in disk_hits {
            s.line_sticker_thumbs.insert(sid, p);
        }
        cx.notify();
    });
    for sid in to_dl {
        let st = store.clone();
        cx.spawn(async move |cx: &mut AsyncApp| {
            let res = spawn_bg(async move {
                let _permit = line_stk_sem().acquire_owned().await.ok()?;
                let r = line_core().cache_sticker_png(&sid).await.ok();
                if let Ok(mut inf) = line_stk_inflight().lock() {
                    inf.remove(&sid);
                }
                r.map(|p| (sid, p))
            })
            .await
            .ok()
            .flatten();
            if let Some((k, path)) = res {
                let _ = cx.update(|cx| {
                    st.update(cx, |s, cx| {
                        s.line_sticker_thumbs.insert(k, path);
                        cx.notify();
                    });
                });
            }
        })
        .detach();
    }
}

/// Gửi một Sticker LINE vào phòng chat đang mở.
pub fn line_send_sticker(
    store: Entity<AppStore>,
    pkg_id: String,
    stk_id: String,
    stk_ver: String,
    cx: &mut App,
) {
    let Some(chat_id) = store.read(cx).line_active_chat.clone() else {
        return;
    };
    let cached_png = store.read(cx).line_sticker_thumbs.get(&stk_id).cloned();
    store.update(cx, |s, cx| {
        s.line_emoji_open = false;
        cx.notify();
    });
    cx.spawn(async move |cx: &mut AsyncApp| {
        let cid = chat_id.clone();
        let sid_bg = stk_id.clone();
        let res = spawn_bg(async move {
            let core = line_core();
            let msg = core.send_sticker(&cid, &pkg_id, &sid_bg, &stk_ver).await?;
            let png = match cached_png {
                Some(p) if p.is_file() => Some(p),
                _ => core.cache_sticker_png(&sid_bg).await.ok(),
            };
            let recent = core.list_recent_stickers(24);
            Ok::<_, String>((msg, png, recent))
        })
        .await;
        let _ = cx.update(|cx| {
            store.update(cx, |s, cx| match res {
                Ok(Ok((msg, png_opt, recent))) => {
                    s.line_recent_stickers = recent;
                    if let Some(p) = png_opt {
                        s.line_sticker_thumbs.insert(stk_id.clone(), p.clone());
                        s.line_media_thumbs.insert(msg.id.clone(), p);
                    }
                    if s.line_active_chat.as_deref() == Some(chat_id.as_str())
                        && !s.line_messages.iter().any(|m| m.id == msg.id)
                    {
                        s.line_messages.push(msg.clone());
                        s.line_scroll_seq = s.line_scroll_seq.wrapping_add(1);
                    }
                    if let Some(c) = s.line_conversations.iter_mut().find(|x| x.id == chat_id) {
                        c.last_text = "[Nhãn dán]".into();
                        c.last_ts = msg.ts;
                    }
                    cx.notify();
                }
                Ok(Err(err)) => s.show_toast(err, true, cx),
                Err(e) => s.show_toast(format!("Gửi Sticker LINE lỗi: {e}"), true, cx),
            });
        });
    })
    .detach();
}

/// Tạo nhóm chat LINE mới từ danh bạ đã chọn.
pub fn line_create_group(
    store: Entity<AppStore>,
    name: String,
    member_mids: Vec<String>,
    cx: &mut App,
) {
    let clean = name.trim().to_string();
    if clean.is_empty() {
        store.update(cx, |s, cx| {
            s.show_toast("Vui lòng nhập tên nhóm LINE", true, cx)
        });
        return;
    }
    store.update(cx, |s, cx| {
        s.show_toast(format!("Đang tạo nhóm LINE «{clean}»…"), false, cx);
    });
    cx.spawn(async move |cx: &mut AsyncApp| {
        let res = spawn_bg(async move { line_core().create_group(&clean, &member_mids).await }).await;
        let _ = cx.update(|cx| {
            let mut open_cid: Option<String> = None;
            store.update(cx, |s, cx| match res {
                Ok(Ok(conv)) => {
                    open_cid = Some(conv.id.clone());
                    s.line_new_chat_open = false;
                    s.line_conversations.retain(|c| c.id != conv.id);
                    s.line_conversations.insert(0, conv.clone());
                    s.show_toast(format!("Đã tạo nhóm LINE «{}» thành công!", conv.name), false, cx);
                    cx.notify();
                }
                Ok(Err(err)) => s.show_toast(err, true, cx),
                Err(e) => s.show_toast(format!("Tạo nhóm LINE lỗi: {e}"), true, cx),
            });
            if let Some(cid) = open_cid {
                line_select_chat(store.clone(), cid, cx);
            }
        });
    })
    .detach();
}

/// Mời thêm thành viên vào nhóm LINE đang mở.
pub fn line_invite_group_members(
    store: Entity<AppStore>,
    chat_id: String,
    member_mids: Vec<String>,
    cx: &mut App,
) {
    if member_mids.is_empty() {
        store.update(cx, |s, cx| {
            s.show_toast("Hãy chọn ít nhất 1 người để mời vào nhóm", true, cx)
        });
        return;
    }
    let cnt = member_mids.len();
    cx.spawn(async move |cx: &mut AsyncApp| {
        let cid = chat_id.clone();
        let res = spawn_bg(async move {
            line_core().invite_group_members(&cid, &member_mids).await
        })
        .await;
        let _ = cx.update(|cx| {
            let mut ok = false;
            store.update(cx, |s, cx| match res {
                Ok(Ok(())) => {
                    ok = true;
                    s.line_invite_modal_open = false;
                    s.show_toast(format!("Đã mời {cnt} thành viên vào nhóm LINE!"), false, cx);
                    cx.notify();
                }
                Ok(Err(err)) => s.show_toast(err, true, cx),
                Err(e) => s.show_toast(format!("Mời thành viên nhóm lỗi: {e}"), true, cx),
            });
            if ok {
                line_open_group_members(store.clone(), cx);
            }
        });
    })
    .detach();
}

/// Mời một thành viên ra khỏi nhóm LINE.
pub fn line_remove_group_member(
    store: Entity<AppStore>,
    chat_id: String,
    member_mid: String,
    member_name: String,
    cx: &mut App,
) {
    cx.spawn(async move |cx: &mut AsyncApp| {
        let cid = chat_id.clone();
        let mid_bg = member_mid.clone();
        let res =
            spawn_bg(async move { line_core().remove_group_member(&cid, &mid_bg).await }).await;
        let _ = cx.update(|cx| {
            store.update(cx, |s, cx| match res {
                Ok(Ok(())) => {
                    s.line_group_members.retain(|m| m.mid != member_mid);
                    s.show_toast(
                        format!("Đã mời «{member_name}» ra khỏi nhóm LINE"),
                        false,
                        cx,
                    );
                    cx.notify();
                }
                Ok(Err(err)) => s.show_toast(err, true, cx),
                Err(e) => s.show_toast(format!("Mời thành viên ra khỏi nhóm lỗi: {e}"), true, cx),
            });
        });
    })
    .detach();
}

/// Đổi tên nhóm LINE.
pub fn line_rename_group(
    store: Entity<AppStore>,
    chat_id: String,
    new_name: String,
    cx: &mut App,
) {
    let clean = new_name.trim().to_string();
    if clean.is_empty() {
        store.update(cx, |s, cx| s.show_toast("Tên nhóm không được để trống", true, cx));
        return;
    }
    cx.spawn(async move |cx: &mut AsyncApp| {
        let cid = chat_id.clone();
        let nm = clean.clone();
        let res = spawn_bg(async move { line_core().rename_group(&cid, &nm).await }).await;
        let _ = cx.update(|cx| {
            store.update(cx, |s, cx| match res {
                Ok(Ok(())) => {
                    s.line_rename_group_modal = None;
                    if let Some(c) = s.line_conversations.iter_mut().find(|x| x.id == chat_id) {
                        c.name = clean.clone();
                    }
                    s.show_toast(format!("Đã đổi tên nhóm thành «{clean}»"), false, cx);
                    cx.notify();
                }
                Ok(Err(err)) => s.show_toast(err, true, cx),
                Err(e) => s.show_toast(format!("Đổi tên nhóm LINE lỗi: {e}"), true, cx),
            });
        });
    })
    .detach();
}

/// Xác nhận rời khỏi nhóm LINE.
pub fn line_leave_group_confirmed(store: Entity<AppStore>, chat_id: String, cx: &mut App) {
    store.update(cx, |s, cx| {
        s.line_leave_confirm = None;
        s.line_members_open = false;
        cx.notify();
    });
    cx.spawn(async move |cx: &mut AsyncApp| {
        let cid = chat_id.clone();
        let res = spawn_bg(async move { line_core().leave_group(&cid).await }).await;
        let _ = cx.update(|cx| {
            store.update(cx, |s, cx| match res {
                Ok(Ok(())) => {
                    s.line_conversations.retain(|c| c.id != chat_id);
                    if s.line_active_chat.as_deref() == Some(chat_id.as_str()) {
                        s.line_active_chat = None;
                        s.line_messages.clear();
                    }
                    s.show_toast("Đã rời khỏi nhóm LINE", false, cx);
                    cx.notify();
                }
                Ok(Err(err)) => s.show_toast(err, true, cx),
                Err(e) => s.show_toast(format!("Rời nhóm LINE thất bại: {e}"), true, cx),
            });
        });
    })
    .detach();
}

/// Đổi tên một Album ảnh LINE.
pub fn line_rename_album(
    store: Entity<AppStore>,
    chat_id: String,
    album_id: String,
    new_title: String,
    cx: &mut App,
) {
    let clean = new_title.trim().to_string();
    if clean.is_empty() {
        store.update(cx, |s, cx| s.show_toast("Tên Album không được để trống", true, cx));
        return;
    }
    cx.spawn(async move |cx: &mut AsyncApp| {
        let cid = chat_id.clone();
        let aid = album_id.clone();
        let ttl = clean.clone();
        let res =
            spawn_bg(async move { line_core().rename_album(&cid, &aid, &ttl).await }).await;
        let _ = cx.update(|cx| {
            store.update(cx, |s, cx| match res {
                Ok(Ok(())) => {
                    s.line_rename_album_modal = None;
                    if let Some(ref mut a) = s.line_active_album {
                        if a.album_id == album_id {
                            a.title = clean.clone();
                        }
                    }
                    if let Some(a) = s.line_albums.iter_mut().find(|x| x.album_id == album_id) {
                        a.title = clean.clone();
                    }
                    s.show_toast(format!("Đã đổi tên Album thành «{clean}»"), false, cx);
                    cx.notify();
                }
                Ok(Err(err)) => s.show_toast(err, true, cx),
                Err(e) => s.show_toast(format!("Đổi tên Album lỗi: {e}"), true, cx),
            });
        });
    })
    .detach();
}

/// Xác nhận xoá hoàn toàn một Album ảnh LINE.
pub fn line_delete_album_confirmed(
    store: Entity<AppStore>,
    chat_id: String,
    album_id: String,
    cx: &mut App,
) {
    store.update(cx, |s, cx| {
        s.line_delete_album_confirm = None;
        cx.notify();
    });
    cx.spawn(async move |cx: &mut AsyncApp| {
        let cid = chat_id.clone();
        let aid = album_id.clone();
        let res = spawn_bg(async move { line_core().delete_album(&cid, &aid).await }).await;
        let _ = cx.update(|cx| {
            store.update(cx, |s, cx| match res {
                Ok(Ok(())) => {
                    s.line_albums.retain(|a| a.album_id != album_id);
                    if s.line_active_album.as_ref().map(|a| a.album_id.as_str())
                        == Some(album_id.as_str())
                    {
                        s.line_active_album = None;
                        s.line_album_photos.clear();
                    }
                    s.show_toast("Đã xoá Album ảnh LINE", false, cx);
                    cx.notify();
                }
                Ok(Err(err)) => s.show_toast(err, true, cx),
                Err(e) => s.show_toast(format!("Xoá Album LINE lỗi: {e}"), true, cx),
            });
        });
    })
    .detach();
}

/// Xoá một ảnh/video khỏi Album LINE đang mở.
pub fn line_delete_album_photo(
    store: Entity<AppStore>,
    photo: line_app::LineAlbumPhoto,
    cx: &mut App,
) {
    let Some(alb) = store.read(cx).line_active_album.clone() else {
        return;
    };
    let pid = if photo.id.is_empty() {
        photo.oid.clone()
    } else {
        photo.id.clone()
    };
    let oid = photo.oid.clone();
    cx.spawn(async move |cx: &mut AsyncApp| {
        let res = spawn_bg(async move {
            line_core()
                .delete_album_photo(&alb.chat_id, &alb.album_id, &pid)
                .await
        })
        .await;
        let _ = cx.update(|cx| {
            store.update(cx, |s, cx| match res {
                Ok(Ok(())) => {
                    s.line_album_photos.retain(|p| p.oid != oid);
                    s.line_album_thumbs.remove(&oid);
                    if let Some(ref mut a) = s.line_active_album {
                        a.photo_count = a.photo_count.saturating_sub(1);
                    }
                    s.show_toast("Đã xoá ảnh khỏi Album LINE", false, cx);
                    cx.notify();
                }
                Ok(Err(err)) => s.show_toast(err, true, cx),
                Err(e) => s.show_toast(format!("Xoá ảnh Album lỗi: {e}"), true, cx),
            });
        });
    })
    .detach();
}
