//! Điều phối toàn bộ tác vụ cho nền tảng LINE cá nhân trong DPZalo:
//! - Lưu CSDL & cấu hình cầu nối tại `<data_dir>/platforms/line/`.
//! - Đăng nhập QR LINE (kèm hiển thị mã PIN 6 số E2EE Letter Sealing).
//! - Đồng bộ hội thoại, tin nhắn, gửi chữ, gửi ảnh và chụp ảnh màn hình gửi thẳng sang LINE.
//! - Vòng nền poll sự kiện tin nhắn mới & đẩy thông báo Windows Toast gắn nhãn `[LINE]`.

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::OnceLock;
use std::time::Duration;

use gpui::{App, AsyncApp, Entity};

use crate::app::store::{AppStore, PlatformKind};
use crate::app::{pick_files_native, spawn_bg};
use crate::system;

static LINE_CORE: OnceLock<line_app::LineCore> = OnceLock::new();
static LINE_POLLER_RUNNING: AtomicBool = AtomicBool::new(false);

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
            if s.line_bridge_url.trim().is_empty() {
                s.line_bridge_url = core.config().bridge_url;
            }
            if s.line_conversations.is_empty() {
                s.line_conversations = core.db.list_conversations();
                s.line_unread_total = core.db.total_unread();
            }
        }
        cx.notify();
        platform == PlatformKind::Line
    });
    if should_init_line {
        line_check_health_and_sync(store, cx);
    }
}

/// Lưu địa chỉ NUC LINE Bridge mới (vd `http://192.168.5.200:8788` hoặc URL HTTPS).
pub fn line_save_bridge_url(store: Entity<AppStore>, url: String, cx: &mut App) {
    let clean = url.trim().to_string();
    if clean.is_empty() {
        return;
    }
    let core = line_core();
    let mut cfg = core.config();
    cfg.bridge_url = clean.clone();
    let _ = core.save_config(cfg);
    store.update(cx, |s, cx| {
        s.line_bridge_url = clean;
        s.show_toast("Đã lưu địa chỉ NUC LINE Bridge", false, cx);
        cx.notify();
    });
    line_check_health_and_sync(store, cx);
}

/// Kiểm tra kết nối NUC LINE Bridge; nếu đã đăng nhập LINE thì tự đồng bộ danh sách hội thoại.
pub fn line_check_health_and_sync(store: Entity<AppStore>, cx: &mut App) {
    store.update(cx, |s, cx| {
        s.line_status_msg = "Đang kết nối NUC LINE Bridge…".to_string();
        cx.notify();
    });
    cx.spawn(async move |cx: &mut AsyncApp| {
        let res = spawn_bg(async move { line_core().health().await }).await;
        let logged_in = match res {
            Ok(Ok(h)) => {
                let is_in = h.logged_in;
                let _ = cx.update(|cx| {
                    store.update(cx, |s, cx| {
                        s.line_bridge_online = h.ok;
                        s.line_logged_in = h.logged_in;
                        s.line_profile = h.profile.clone();
                        s.line_status_msg = if h.logged_in {
                            let name = h
                                .profile
                                .as_ref()
                                .map(|p| p.name.as_str())
                                .unwrap_or("LINE");
                            format!("Đã kết nối LINE ({name})")
                        } else {
                            "NUC Bridge sẵn sàng · Bấm Tạo mã QR để đăng nhập LINE".to_string()
                        };
                        cx.notify();
                    });
                });
                is_in
            }
            Ok(Err(err)) => {
                let _ = cx.update(|cx| {
                    store.update(cx, |s, cx| {
                        s.line_bridge_online = false;
                        s.line_status_msg = err;
                        cx.notify();
                    });
                });
                false
            }
            Err(e) => {
                let _ = cx.update(|cx| {
                    store.update(cx, |s, cx| {
                        s.line_bridge_online = false;
                        s.line_status_msg = format!("Lỗi kết nối nền: {e}");
                        cx.notify();
                    });
                });
                false
            }
        };
        if logged_in {
            let st1 = store.clone();
            let st2 = store.clone();
            let _ = cx.update(|cx| {
                line_sync_conversations(st1, cx);
                ensure_line_event_poller(st2, cx);
            });
        }
    })
    .detach();
}

/// Tạo mã QR đăng nhập LINE cá nhân và tự động theo dõi trạng thái quét + mã PIN 6 số.
pub fn line_start_qr(store: Entity<AppStore>, cx: &mut App) {
    let can_start = store.update(cx, |s, cx| {
        if s.line_qr_busy {
            return false;
        }
        s.line_qr_busy = true;
        s.line_qr_pin.clear();
        s.line_qr_png_b64 = None;
        s.line_status_msg = "Đang tạo mã QR đăng nhập LINE từ NUC…".to_string();
        cx.notify();
        true
    });
    if !can_start {
        return;
    }

    cx.spawn(async move |cx: &mut AsyncApp| {
        let start_res = spawn_bg(async move { line_core().qr_start().await }).await;
        let session_id = match start_res {
            Ok(Ok(qr)) if !qr.session_id.is_empty() => {
                let sid = qr.session_id.clone();
                let _ = cx.update(|cx| {
                    store.update(cx, |s, cx| {
                        s.line_qr_busy = false;
                        s.line_qr_session = Some(qr.session_id.clone());
                        s.line_qr_png_b64 = if qr.qr_png_b64.is_empty() {
                            None
                        } else {
                            Some(qr.qr_png_b64)
                        };
                        s.line_status_msg =
                            "Mở app LINE trên điện thoại → Quét mã QR này để đăng nhập".to_string();
                        cx.notify();
                    });
                });
                sid
            }
            Ok(Ok(qr)) => {
                let msg = if qr.error.is_empty() {
                    "Không nhận được mã QR từ NUC Bridge".to_string()
                } else {
                    qr.error
                };
                let _ = cx.update(|cx| {
                    store.update(cx, |s, cx| {
                        s.line_qr_busy = false;
                        s.line_status_msg = msg;
                        cx.notify();
                    });
                });
                return;
            }
            Ok(Err(e)) => {
                let _ = cx.update(|cx| {
                    store.update(cx, |s, cx| {
                        s.line_qr_busy = false;
                        s.line_status_msg = e;
                        cx.notify();
                    });
                });
                return;
            }
            Err(e) => {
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

        // Vòng lặp poll trạng thái QR (tối đa ~3 phút)
        for _ in 0..120 {
            cx.background_executor()
                .timer(Duration::from_millis(1500))
                .await;
            let still_same = store.read_with(cx, |s, _| {
                s.line_qr_session.as_deref() == Some(session_id.as_str()) && !s.line_logged_in
            });
            if !still_same {
                return;
            }
            let sid_bg = session_id.clone();
            let poll_res = spawn_bg(async move { line_core().qr_poll(&sid_bg).await }).await;
            let Ok(Ok(poll)) = poll_res else {
                continue;
            };
            match poll.status.as_str() {
                "pin_required" => {
                    let pin = poll.pin.clone();
                    let _ = cx.update(|cx| {
                        store.update(cx, |s, cx| {
                            s.line_qr_pin = pin.clone();
                            s.line_status_msg = format!(
                                "Nhập mã xác nhận 6 số [{pin}] vào app LINE trên điện thoại để hoàn tất!"
                            );
                            cx.notify();
                        });
                    });
                }
                "logged_in" => {
                    let prof = poll.profile.clone();
                    let _ = cx.update(|cx| {
                        store.update(cx, |s, cx| {
                            s.line_logged_in = true;
                            s.line_bridge_online = true;
                            s.line_profile = prof;
                            s.line_qr_session = None;
                            s.line_qr_png_b64 = None;
                            s.line_qr_pin.clear();
                            s.line_status_msg = "Đã đăng nhập LINE thành công!".to_string();
                            s.show_toast("Đã đăng nhập LINE thành công!", false, cx);
                            cx.notify();
                        });
                        line_sync_conversations(store.clone(), cx);
                        ensure_line_event_poller(store.clone(), cx);
                    });
                    return;
                }
                "expired" | "error" => {
                    let msg = if poll.error.is_empty() {
                        "Mã QR LINE đã hết hạn — bấm Tạo mã QR để thử lại".to_string()
                    } else {
                        poll.error
                    };
                    let _ = cx.update(|cx| {
                        store.update(cx, |s, cx| {
                            s.line_qr_session = None;
                            s.line_qr_png_b64 = None;
                            s.line_qr_pin.clear();
                            s.line_status_msg = msg;
                            cx.notify();
                        });
                    });
                    return;
                }
                _ => {}
            }
        }
    })
    .detach();
}

/// Tải lại danh sách hội thoại LINE từ NUC Bridge và lưu vào `line.db`.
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

/// Chọn 1 hội thoại LINE: hiện ngay tin nhắn cục bộ trong `line.db` rồi đồng bộ tin mới từ NUC.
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

/// Gửi tin nhắn chữ sang hội thoại LINE đang mở.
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
                    store.update(cx, |s, cx| {
                        s.show_toast(err, true, cx);
                    });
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

/// Chọn ảnh từ máy tính và gửi thẳng sang hội thoại LINE đang mở.
pub fn line_pick_and_send_image(store: Entity<AppStore>, cx: &mut App) {
    let Some(chat_id) = store.read(cx).line_active_chat.clone() else {
        return;
    };
    cx.spawn(async move |cx: &mut AsyncApp| {
        let paths = spawn_bg(async move {
            pick_files_native("Chọn ảnh để gửi sang LINE", true, false).await
        })
        .await
        .unwrap_or_default();
        let Some(first) = paths.into_iter().next() else {
            return;
        };
        let cid = chat_id.clone();
        let p = PathBuf::from(&first);
        let res = spawn_bg(async move { line_core().send_image(&cid, &p).await }).await;
        match res {
            Ok(Ok(msg)) => {
                let _ = cx.update(|cx| {
                    store.update(cx, |s, cx| {
                        if s.line_active_chat.as_deref() == Some(chat_id.as_str()) {
                            s.line_messages.push(msg);
                        }
                        s.show_toast("Đã gửi ảnh sang LINE", false, cx);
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

/// Chụp vùng màn hình bằng công cụ chụp native DPZalo và gửi ngay sang LINE + copy Clipboard.
pub fn line_screenshot_and_send(store: Entity<AppStore>, hide_window: bool, cx: &mut App) {
    let Some(chat_id) = store.read(cx).line_active_chat.clone() else {
        return;
    };
    let hwnd = system::screenshot::capture_active_window_hwnd();
    cx.spawn(async move |cx: &mut AsyncApp| {
        let cap: Result<Result<Option<String>, String>, _> = spawn_bg(async move {
            match tokio::task::spawn_blocking(move || {
                let out = system::screenshot::capture_screen(
                    system::screenshot::CaptureMode::Region,
                    hide_window,
                    hwnd,
                )?;
                match out {
                    system::screenshot::CaptureOutcome::Captured(shot) => {
                        let _ = crate::app::copy_image_to_clipboard(
                            &[],
                            shot.width as usize,
                            shot.height as usize,
                            shot.rgba,
                        );
                        Ok(Some(shot.path))
                    }
                    system::screenshot::CaptureOutcome::Cancelled => Ok(None),
                }
            })
            .await
            {
                Ok(inner) => inner,
                Err(e) => Err(e.to_string()),
            }
        })
        .await;

        let Ok(Ok(Some(path))) = cap else {
            return;
        };
        let cid = chat_id.clone();
        let pb = PathBuf::from(&path);
        let res = spawn_bg(async move { line_core().send_image(&cid, &pb).await }).await;
        match res {
            Ok(Ok(msg)) => {
                let _ = cx.update(|cx| {
                    store.update(cx, |s, cx| {
                        if s.line_active_chat.as_deref() == Some(chat_id.as_str()) {
                            s.line_messages.push(msg);
                        }
                        s.show_toast("Đã chụp màn hình, copy Clipboard và gửi sang LINE", false, cx);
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

/// Đăng xuất phiên LINE hiện tại trên NUC Bridge.
pub fn line_logout(store: Entity<AppStore>, cx: &mut App) {
    cx.spawn(async move |cx: &mut AsyncApp| {
        let _ = spawn_bg(async move { line_core().logout().await }).await;
        let _ = cx.update(|cx| {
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
        });
    })
    .detach();
}

/// Vòng nền nhận sự kiện tin nhắn LINE mới từ NUC Bridge (mỗi 3 giây, tự dừng nếu đăng xuất).
pub fn ensure_line_event_poller(store: Entity<AppStore>, cx: &mut App) {
    if LINE_POLLER_RUNNING
        .compare_exchange(false, true, Ordering::Acquire, Ordering::Relaxed)
        .is_err()
    {
        return;
    }
    cx.spawn(async move |cx: &mut AsyncApp| {
        loop {
            cx.background_executor().timer(Duration::from_secs(3)).await;
            let (logged_in, since_ts) =
                store.read_with(cx, |s, _| (s.line_logged_in, s.line_last_event_ts));
            if !logged_in {
                LINE_POLLER_RUNNING.store(false, Ordering::Release);
                return;
            }
            let res = spawn_bg(async move { line_core().poll_events(since_ts).await }).await;
            let Ok(Ok(ev_resp)) = res else {
                continue;
            };
            if ev_resp.events.is_empty() && ev_resp.server_ts <= since_ts {
                continue;
            }
            let new_ts = ev_resp.server_ts.max(since_ts);
            let mut incoming_msgs: Vec<line_app::LineMessage> = Vec::new();
            for ev in ev_resp.events {
                if let Some(mv) = ev.get("message") {
                    if let Ok(m) = serde_json::from_value::<line_app::LineMessage>(mv.clone()) {
                        incoming_msgs.push(m);
                    }
                }
            }
            let _ = cx.update(|cx| {
                store.update(cx, |s, cx| {
                    s.line_last_event_ts = new_ts;
                    s.line_unread_total = ev_resp.unread_total;
                    for m in &incoming_msgs {
                        if s.line_active_chat.as_deref() == Some(m.chat_id.as_str())
                            && !s.line_messages.iter().any(|x| x.id == m.id)
                        {
                            s.line_messages.push(m.clone());
                        }
                        if let Some(c) = s.line_conversations.iter_mut().find(|x| x.id == m.chat_id) {
                            c.last_text = m.text.clone();
                            c.last_ts = m.ts;
                            if !m.mine && s.line_active_chat.as_deref() != Some(m.chat_id.as_str()) {
                                c.unread += 1;
                            }
                        }
                        if !m.mine && s.shell_settings.notifications {
                            system::notify_incoming(system::IncomingMessage {
                                thread_id: format!("line:{}", m.chat_id),
                                thread_name: format!("[LINE] {}", m.sender_name),
                                sender: m.sender_name.clone(),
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
    })
    .detach();
}
