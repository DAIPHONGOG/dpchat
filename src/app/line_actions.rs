//! Điều phối toàn bộ tác vụ nền tảng LINE cá nhân kết nối TRỰC TIẾP (Pure Rust Direct):
//! - Đăng nhập QR trực tiếp tới `https://legy.line-apps.com` từ bất cứ đâu (không cần NUC).
//! - Hiển thị mã xác nhận 6 số E2EE trên DPZalo, lưu phiên cục bộ tại `<data_dir>/platforms/line/`.
//! - Đồng bộ hội thoại, tin nhắn, gửi chữ và long-poll realtime đẩy thông báo Windows `[LINE]`.

use std::io::Write as _;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::OnceLock;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use gpui::{App, AsyncApp, Entity};

use crate::app::spawn_bg;
use crate::app::store::{AppStore, PlatformKind};
use crate::system;

static LINE_CORE: OnceLock<line_app::LineCore> = OnceLock::new();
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

pub fn line_core() -> &'static line_app::LineCore {
    LINE_CORE.get_or_init(|| {
        let base = zalo_app::default_data_dir()
            .unwrap_or_else(|_| std::env::temp_dir().join("dpzalo"));
        line_app::LineCore::open(&base).unwrap_or_else(|_| {
            line_app::LineCore::open(&std::env::temp_dir().join("dpzalo-line-fallback"))
                .expect("open fallback LineCore")
        })
    })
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
            if s.line_conversations.is_empty() {
                s.line_conversations = core.db.list_conversations();
                s.line_unread_total = core.db.total_unread();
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
                let _ = cx.update(|cx| {
                    store.update(cx, |s, cx| {
                        s.line_conversations = list;
                        s.line_unread_total = unread;
                        s.line_status_msg = format!("Đã đồng bộ {count} hội thoại LINE");
                        cx.notify();
                    });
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

/// Chọn 1 hội thoại LINE: hiện ngay tin nhắn cục bộ trong `line.db` rồi đồng bộ trực tiếp từ LINE.
pub fn line_select_chat(store: Entity<AppStore>, chat_id: String, cx: &mut App) {
    let cached = line_core().db.messages_for(&chat_id, 60);
    line_core().db.mark_conversation_read(&chat_id);
    let unread = line_core().db.total_unread();
    store.update(cx, |s, cx| {
        s.line_active_chat = Some(chat_id.clone());
        s.line_album_open = false;
        s.line_active_album = None;
        s.line_messages = cached;
        for c in &mut s.line_conversations {
            if c.id == chat_id {
                c.unread = 0;
            }
        }
        s.line_unread_total = unread;
        cx.notify();
    });

    cx.spawn(async move |cx: &mut AsyncApp| {
        let cid = chat_id.clone();
        let res = spawn_bg(async move { line_core().sync_messages(&cid, 60).await }).await;
        if let Ok(Ok(msgs)) = res {
            let _ = cx.update(|cx| {
                store.update(cx, |s, cx| {
                    if s.line_active_chat.as_deref() == Some(chat_id.as_str()) {
                        s.line_messages = msgs;
                        cx.notify();
                    }
                });
            });
        }
    })
    .detach();
}

/// Gửi tin nhắn chữ trực tiếp sang hội thoại LINE đang mở.
pub fn line_send_text(store: Entity<AppStore>, text: String, cx: &mut App) {
    let clean = text.trim().to_string();
    if clean.is_empty() {
        return;
    }
    let Some(chat_id) = store.read(cx).line_active_chat.clone() else {
        return;
    };
    cx.spawn(async move |cx: &mut AsyncApp| {
        let cid = chat_id.clone();
        let txt = clean.clone();
        let res = spawn_bg(async move { line_core().send_text(&cid, &txt).await }).await;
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
                    let _ = cx.update(|cx| {
                        store.update(cx, |s, cx| {
                            for m in &incoming_msgs {
                                if s.line_active_chat.as_deref() == Some(m.chat_id.as_str())
                                    && !s.line_messages.iter().any(|x| x.id == m.id)
                                {
                                    s.line_messages.push(m.clone());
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
                                    let title = s
                                        .line_conversations
                                        .iter()
                                        .find(|c| c.id == m.chat_id)
                                        .map(|c| c.name.clone())
                                        .unwrap_or_else(|| m.sender_id.clone());
                                    system::notify_incoming(system::IncomingMessage {
                                        thread_id: format!("line:{}", m.chat_id),
                                        thread_name: format!("[LINE] {title}"),
                                        sender: title,
                                        text: m.text.clone(),
                                        is_group: m.chat_id.starts_with('c'),
                                        mine: false,
                                        muted: false,
                                    });
                                }
                            }
                            cx.notify();
                        });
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
