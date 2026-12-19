//! Cửa sổ chính chỉ dựng màn PIN khi đang khoá, kể cả khi mở lại từ khay.
use super::{
    common::action_btn,
    icons::{icon, IconKind},
    theme,
};
use crate::app::{
    app_lock::{self, IdleTimer, LockError, Mode, Outcome, DIGITS},
    chat_actions, events, spawn_bg, AppEvent, AppStore,
};
use crate::i18n::t;
use crate::system::auth::{NativeAuth, SystemAuth};
use gpui::prelude::*;
use gpui::{
    div, px, AnyElement, App, AsyncApp, Div, Entity, FocusHandle, FontWeight, Stateful, Window,
};
use std::time::Duration;

pub fn start(store: Entity<AppStore>, cx: &mut App) {
    submit(&store, cx);
    cx.spawn(async move |cx: &mut AsyncApp| loop {
        cx.background_executor().timer(Duration::from_secs(1)).await;
        cx.update(|cx| {
            if store.read(cx).app_lock.due() {
                lock(&store, cx);
            } else if store.read(cx).app_lock.error.is_some() {
                store.update(cx, |s, cx| {
                    if s.app_lock.expire_cooldown() {
                        cx.notify();
                    }
                });
            }
        });
    })
    .detach();
}

pub fn configure(store: &Entity<AppStore>, cx: &mut App) {
    store.update(cx, |s, cx| {
        let l = &mut s.app_lock;
        if l.mode != Mode::Ready || l.busy {
            return;
        }
        l.enter(if l.enabled {
            Mode::Disable
        } else {
            Mode::Create
        });
        cx.notify();
    });
}

pub fn lock(store: &Entity<AppStore>, cx: &mut App) {
    store.update(cx, |s, cx| {
        let l = &mut s.app_lock;
        l.closed = true;
        if !l.enabled {
            if !l.locked() {
                l.enter(Mode::Ready);
            }
            return;
        }
        l.enter(Mode::Unlock);
        s.emit_incoming_call_window(cx);
        cx.notify();
    });
}

pub fn set_timer(store: &Entity<AppStore>, timer: IdleTimer, cx: &mut App) {
    store.update(cx, |s, cx| {
        if !s.app_lock.begin_timer_save(timer) {
            return;
        }
        cx.notify();
        cx.spawn(async move |this, cx| {
            let saved = matches!(
                spawn_bg(async move { app_lock::save_timer(timer) }).await,
                Ok(Ok(()))
            );
            let _ = this.update(cx, |s, cx| {
                s.app_lock.finish_timer_save(saved.then_some(timer));
                if !saved {
                    s.show_toast(
                        t(
                            s.lang(),
                            "Không lưu được cài đặt tự khoá.",
                            "Could not save auto-lock settings.",
                        ),
                        true,
                        cx,
                    );
                }
                cx.notify();
            });
        })
        .detach();
    });
}

pub fn track(root: Stateful<Div>, store: &Entity<AppStore>, cx: &App) -> Stateful<Div> {
    let keys = store.clone();
    let lock = &store.read(cx).app_lock;
    let track_idle = lock.enabled && lock.timer.enabled;
    let root = root.capture_key_down(move |e, _, cx| {
        if e.keystroke.modifiers == gpui::Modifiers::control()
            && e.keystroke.key.eq_ignore_ascii_case("l")
        {
            cx.stop_propagation();
            keys.update(cx, |s, cx| {
                s.app_lock.shortcut();
                if s.app_lock.locked() {
                    s.emit_incoming_call_window(cx);
                }
                cx.notify();
            });
        } else if track_idle {
            keys.update(cx, |s, _| s.app_lock.activity());
        }
    });
    if !track_idle {
        return root;
    }
    let clicks = store.clone();
    let movement = store.clone();
    let wheel = store.clone();
    root.capture_any_mouse_down(move |_, _, cx| clicks.update(cx, |s, _| s.app_lock.activity()))
        .on_mouse_move(move |_, _, cx| movement.update(cx, |s, _| s.app_lock.activity()))
        .on_scroll(move |_, _, cx| wheel.update(cx, |s, _| s.app_lock.activity()))
}

fn submit(store: &Entity<AppStore>, cx: &mut App) {
    let Some((mode, input)) = store.update(cx, |s, cx| {
        let job = s.app_lock.begin();
        cx.notify();
        job
    }) else {
        return;
    };
    let store = store.clone();
    cx.spawn(async move |cx: &mut AsyncApp| {
        let result = spawn_bg(async move { app_lock::run(mode, input) })
            .await
            .unwrap_or(Outcome::StorageError);
        cx.update(|cx| finish(store, mode, result, cx));
    })
    .detach();
}

fn native_unlock(store: &Entity<AppStore>, cx: &mut App) {
    let Some(timer) = store.update(cx, |s, cx| {
        if !s.app_lock.begin_native() {
            return None;
        }
        cx.notify();
        Some(s.app_lock.timer)
    }) else {
        return;
    };
    let auth = SystemAuth::capture();
    let store = store.clone();
    cx.spawn(async move |cx: &mut AsyncApp| {
        let verified = spawn_bg(async move {
            // Chạy trên luồng OS riêng biệt để `RoInitialize(RO_INIT_MULTITHREADED)` trên Windows
            // không bao giờ đụng `RPC_E_CHANGED_MODE` với các thread COM STA trong Tokio blocking pool.
            let (tx, rx) = tokio::sync::oneshot::channel();
            if std::thread::Builder::new()
                .name("dpchat-native-auth".into())
                .spawn(move || {
                    let _ = tx.send(auth.verify());
                })
                .is_err()
            {
                return false;
            }
            matches!(
                tokio::time::timeout(Duration::from_secs(100), rx).await,
                Ok(Ok(true))
            )
        })
        .await
        .unwrap_or(false);
        let result = if verified {
            Outcome::Ready(Some(timer))
        } else {
            Outcome::NativeFailed
        };
        cx.update(|cx| finish(store, Mode::Unlock, result, cx));
    })
    .detach();
}

fn finish(store: Entity<AppStore>, mode: Mode, result: Outcome, cx: &mut App) {
    let mut boot = false;
    let mut reload = None;
    store.update(cx, |s, cx| {
        s.app_lock.finish(result);
        if s.app_lock.mode == Mode::Ready {
            boot = std::mem::take(&mut s.app_lock.boot_pending);
            if !boot && mode == Mode::Unlock && s.logged_in {
                reload = s.active.clone();
                s.emit_incoming_call_window(cx);
                s.emit_active_call_window(cx);
            }
        }
        cx.notify();
    });
    if boot {
        events::boot_session(store.clone(), cx);
    } else if let Some(tid) = reload {
        chat_actions::load_chat(store.clone(), tid, cx);
    }
}

fn confirm_logout(store: &Entity<AppStore>, cx: &mut App) {
    let start = store.update(cx, |s, cx| {
        let l = &mut s.app_lock;
        if l.mode != Mode::ConfirmLogout || l.busy {
            return false;
        }
        l.busy = true;
        cx.notify();
        true
    });
    if !start {
        return;
    }
    let store = store.clone();
    cx.spawn(async move |cx: &mut AsyncApp| {
        let logged_out = matches!(spawn_bg(crate::api::logout(false)).await, Ok(Ok(())));
        let cleared = logged_out
            && matches!(
                spawn_bg(async {
                    let dir = zalo_app::default_data_dir().map_err(|_| ())?;
                    app_lock::clear_pin_after_logout(&dir)
                })
                .await,
                Ok(Ok(()))
            );
        cx.update(|cx| {
            if logged_out {
                events::reset_session(store.clone(), cx);
            }
            store.update(cx, |s, cx| {
                if logged_out {
                    s.app_lock.boot_pending = false;
                }
                if cleared {
                    s.app_lock.finish(Outcome::Ready(None));
                } else {
                    s.app_lock.busy = false;
                    s.app_lock.enter(Mode::Unlock);
                    s.app_lock.error = Some(LockError::Logout);
                }
                cx.notify();
            });
            if logged_out {
                events::start_qr(store, cx);
            }
        });
    })
    .detach();
}

fn input(store: &Entity<AppStore>, key: &str, cx: &mut App) {
    let key = app_lock::normalize_key(key);
    if key == "enter" {
        submit(store, cx);
        return;
    }
    store.update(cx, |s, cx| {
        let l = &mut s.app_lock;
        if l.busy
            || l.cooling_down()
            || matches!(l.mode, Mode::Loading | Mode::Unavailable | Mode::Ready)
        {
            return;
        }
        if l.mode == Mode::ConfirmLogout {
            if key == "escape" {
                l.enter(Mode::Unlock);
                cx.notify();
            }
            return;
        }
        l.activity();
        match key {
            "escape" if !l.locked() => l.enter(Mode::Ready),
            "backspace" => {
                l.input.pop();
            }
            k if k.len() == 1 && k.as_bytes()[0].is_ascii_digit() && l.input.len() < DIGITS => {
                l.input.push_str(k)
            }
            _ => return,
        }
        l.error = None;
        cx.notify();
    });
}

pub fn render(
    store: &Entity<AppStore>,
    focus: &FocusHandle,
    window: &mut Window,
    cx: &mut App,
) -> AnyElement {
    if !focus.is_focused(window) {
        window.focus(focus, cx);
    }
    let s = store.read(cx);
    let l = &s.app_lock;
    let lang = s.lang();
    let pal = theme::palette(&s.shell_settings.theme);
    let title = match l.mode {
        Mode::Create => t(lang, "Tạo PIN gồm 6 chữ số", "Create a 6-digit PIN"),
        Mode::Confirm => t(lang, "Nhập lại PIN", "Confirm your PIN"),
        Mode::Disable => t(lang, "Nhập PIN để tắt khoá", "Enter PIN to disable lock"),
        Mode::Unavailable => t(
            lang,
            "Không đọc được cấu hình PIN",
            "Unable to load PIN settings",
        ),
        Mode::ConfirmLogout => t(lang, "Đăng xuất và xoá PIN?", "Log out and remove PIN?"),
        Mode::Loading => "DPChat",
        _ => t(lang, "DPChat đã khoá", "DPChat is locked"),
    };
    let mut card = div()
        .flex()
        .flex_col()
        .items_center()
        .gap(px(12.))
        .p(px(20.))
        .rounded(px(18.))
        .bg(pal.surface)
        .border_1()
        .border_color(pal.border)
        .child(icon(IconKind::Lock, 28., pal.accent_fg))
        .child(
            div()
                .text_size(px(18.))
                .font_weight(FontWeight::SEMIBOLD)
                .child(title),
        );
    if l.busy {
        card = card.child(t(lang, "Đang kiểm tra…", "Checking…"));
    } else if l.mode == Mode::ConfirmLogout {
        let confirm = store.clone();
        let cancel = store.clone();
        card = card
            .child(t(
                lang,
                "Bạn cần quét QR để đăng nhập lại.",
                "Scan a QR code to sign in again.",
            ))
            .child(action_btn(
                "confirm-logout",
                t(lang, "Đăng xuất", "Log out"),
                true,
                true,
                pal,
                move |_, cx| confirm_logout(&confirm, cx),
            ))
            .child(action_btn(
                "cancel-logout",
                t(lang, "Huỷ", "Cancel"),
                false,
                false,
                pal,
                move |_, cx| {
                    cancel.update(cx, |s, cx| {
                        if !s.app_lock.busy && s.app_lock.mode == Mode::ConfirmLogout {
                            s.app_lock.enter(Mode::Unlock);
                            cx.notify();
                        }
                    })
                },
            ));
    } else if l.mode == Mode::Unavailable {
        let st = store.clone();
        card = card.child(action_btn(
            "retry-pin",
            t(lang, "Thử lại", "Retry"),
            true,
            false,
            pal,
            move |_, cx| submit(&st, cx),
        ));
    } else {
        let dots = "● ".repeat(l.input.len()) + &"○ ".repeat(DIGITS - l.input.len());
        card = card.child(
            div()
                .text_size(px(19.))
                .text_color(pal.accent_fg)
                .child(dots),
        );
        let hint = if l.cooling_down() {
            t(
                lang,
                "Sai 5 lần. Thử lại sau 30 giây.",
                "Five attempts. Retry in 30 seconds.",
            )
        } else if l.error.is_none() {
            ""
        } else if l.error == Some(LockError::Mismatch) {
            t(
                lang,
                "Hai lần nhập PIN không khớp.",
                "The PINs do not match.",
            )
        } else if l.error == Some(LockError::Native) {
            t(
                lang,
                "Chưa xác thực được. Bạn có thể nhập PIN.",
                "Could not verify. You can use your PIN.",
            )
        } else if l.error == Some(LockError::Logout) {
            t(
                lang,
                "Chưa xoá được phiên hoặc PIN. Vui lòng thử lại.",
                "Could not clear the session or PIN. Try again.",
            )
        } else if l.error == Some(LockError::Storage) {
            t(
                lang,
                "Kiểm tra lại PIN và quyền lưu tệp.",
                "Check the PIN and file permissions.",
            )
        } else {
            t(lang, "Không xác nhận được PIN.", "Could not verify PIN.")
        };
        card = card.child(div().text_color(pal.danger).text_size(px(12.)).child(hint));
        for keys in [
            ["1", "2", "3"],
            ["4", "5", "6"],
            ["7", "8", "9"],
            ["backspace", "0", "enter"],
        ] {
            let mut row = div().flex().gap(px(8.));
            for key in keys {
                let st = store.clone();
                let label = match key {
                    "backspace" => "⌫",
                    "enter" => "OK",
                    _ => key,
                };
                row = row.child(div().w(px(64.)).flex().flex_col().child(action_btn(
                    key,
                    label,
                    key == "enter",
                    false,
                    pal,
                    move |_, cx| input(&st, key, cx),
                )));
            }
            card = card.child(row);
        }
        if l.mode == Mode::Unlock {
            let auth = store.clone();
            let label = if cfg!(target_os = "windows") {
                "Windows Hello"
            } else if cfg!(target_os = "macos") {
                t(lang, "Touch ID hoặc mật khẩu", "Touch ID or password")
            } else {
                t(lang, "Xác thực qua Polkit", "Authenticate with Polkit")
            };
            card = card.child(action_btn(
                "lock-native",
                label,
                false,
                false,
                pal,
                move |_, cx| native_unlock(&auth, cx),
            ));
            let st = store.clone();
            card = card.child(action_btn(
                "lock-logout",
                t(lang, "Đăng xuất", "Log out"),
                false,
                true,
                pal,
                move |_, cx| {
                    st.update(cx, |s, cx| {
                        if !s.app_lock.busy && s.app_lock.mode == Mode::Unlock {
                            s.app_lock.enter(Mode::ConfirmLogout);
                            cx.notify();
                        }
                    })
                },
            ));
        } else if !l.locked() {
            let st = store.clone();
            card = card.child(action_btn(
                "cancel-pin",
                t(lang, "Huỷ", "Cancel"),
                false,
                false,
                pal,
                move |_, cx| input(&st, "escape", cx),
            ));
        }
    }
    if l.locked() {
        let direct = s
            .call_state
            .as_ref()
            .is_some_and(|c| !matches!(c.state.as_str(), "incoming" | "incoming-ended" | "ended"));
        let group = s.group_call.as_ref().is_some_and(|g| {
            !g.incoming() && !matches!(g.state.as_str(), "incoming-ended" | "ended")
        });
        if direct || group {
            let st = store.clone();
            card = card
                .child(t(lang, "Cuộc gọi vẫn đang hoạt động", "Call still active"))
                .child(action_btn(
                    "lock-hangup",
                    t(lang, "Gác máy", "Hang up"),
                    false,
                    true,
                    pal,
                    move |_, cx| {
                        if direct {
                            crate::app::call_actions::call_hangup(st.clone(), cx);
                        } else {
                            crate::app::call_actions::group_hangup(st.clone(), cx);
                        }
                    },
                ));
        } else if s.call_state.as_ref().is_some_and(|c| c.state == "incoming")
            || s.group_call.as_ref().is_some_and(|g| g.incoming())
        {
            card = card.child(t(
                lang,
                "Mở khoá để nhận cuộc gọi",
                "Unlock to answer the call",
            ));
        }
    }
    let keys = store.clone();
    div()
        .id("app-lock")
        .track_focus(focus)
        .size_full()
        .flex()
        .flex_col()
        .items_center()
        .justify_center()
        .font_family(theme::current_ui_font_family())
        .text_size(px(13.))
        .bg(pal.bg)
        .text_color(pal.text)
        .on_key_down(move |e, _, cx| {
            cx.stop_propagation();
            let k = &e.keystroke;
            if k.modifiers.control && k.key.eq_ignore_ascii_case("q") {
                keys.update(cx, |_, cx| cx.emit(AppEvent::QuitApp));
            } else if !k.modifiers.control && !k.modifiers.alt && !k.modifiers.platform {
                input(&keys, &k.key, cx);
            }
        })
        .child(card)
        .into_any_element()
}
