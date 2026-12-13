//! Cửa sổ chính chỉ dựng màn PIN khi đang khoá, kể cả khi mở lại từ khay.
use super::{
    common::action_btn,
    icons::{icon, IconKind},
    theme,
};
use crate::app::{
    app_lock::{self, IdleTimer, Mode, Outcome, DIGITS},
    chat_actions, events, spawn_bg, AppEvent, AppStore,
};
use crate::i18n::t;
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
            } else if store.read(cx).app_lock.error {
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
        s.emit_active_call_window(cx);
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
                    s.emit_active_call_window(cx);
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
        cx.update(|cx| {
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
        });
    })
    .detach();
}

fn input(store: &Entity<AppStore>, key: &str, cx: &mut App) {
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
        l.error = false;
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
        Mode::Loading => "Zalux",
        _ => t(lang, "Zalux đã khoá", "Zalux is locked"),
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
        } else if !l.error {
            ""
        } else if l.mode == Mode::Create {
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
        if !l.locked() {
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
