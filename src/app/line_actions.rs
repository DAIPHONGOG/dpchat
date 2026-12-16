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
                let _ = cx.update(|cx| {
                    store.update(cx, |s, cx| {
                        s.line_bridge_online = true;
                        s.line_logged_in = true;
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
                log_qr_step(&format!("gen={gen} finish_qr_login OK"));
                let prof = sess.profile.clone();
                let _ = cx.update(|cx| {
                    store.update(cx, |s, cx| {
                        s.line_logged_in = true;
                        s.line_bridge_online = true;
                        s.line_profile = Some(prof);
                        s.line_qr_session = None;
                        s.line_qr_png_b64 = None;
                        s.line_qr_pin.clear();
                        s.line_status_msg = "Đã đăng nhập LINE thành công!".to_string();
                        s.show_toast("Đã đăng nhập LINE thành công!", false, cx);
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
                let _ = cx.update(|cx| {
                    store.update(cx, |s, cx| {
                        s.line_conversations = list;
                        s.line_unread_total = unread;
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
        s.line_status_msg = "Đã đăng xuất LINE".to_string();
        s.show_toast("Đã đăng xuất LINE", false, cx);
        cx.notify();
    });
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
