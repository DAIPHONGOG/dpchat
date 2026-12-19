//! Thanh điều hướng dọc 64px bên trái của DPChat (GPUI).
//!
//! - Trên cùng: Avatar chính mình (`42×42` tròn + chấm online xanh `10px`) bấm mở thẻ hồ sơ cá nhân
//!   qua `social_actions::open_person_card`.
//! - Đúng 4 tab điều hướng (`RAIL_TABS`):
//!   0: Tin nhắn (`Chat` + huy hiệu đỏ tổng chưa đọc `99+`)
//!   1: Bạn bè (`UserPlus` — tự nạp danh bạ & lời mời khi bấm)
//!   2: Thông báo (`Bell` + huy hiệu đỏ thông báo chưa xem — tự nạp thông báo khi bấm)
//!   4: Thùng rác (`Trash` + huy hiệu phụ số tin trong thùng rác — tự làm mới bộ đệm khi bấm)
//! - Dưới cùng: `flex_1()` spacer và duy nhất nút **Thiết lập DPChat** (`Settings`).

use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use gpui::prelude::*;
use gpui::{AnyElement, App, Entity, SharedString, Window, div, px};
use gpui_component::tooltip::Tooltip;

use crate::api;
use crate::app::{AppEvent, AppStore, chat_actions, social_actions};
use crate::i18n::{Lang, t};
use crate::ui::common::{count_badge, render_avatar};
use crate::ui::icons::{IconKind, icon};
use crate::ui::theme::{Palette, hex, hexa, palette};

/// 4 tab thanh điều hướng trái: Tin nhắn · Bạn bè · Thông báo · Thùng rác.
#[allow(dead_code)]
pub const RAIL_TABS: &[(usize, &str, &str)] = &[
    (0, "Tin nhắn", "chat"),
    (1, "Bạn bè", "user-plus"),
    (2, "Thông báo", "bell"),
    (4, "Thùng rác", "trash"),
];

pub fn rail_tab_label(tab: usize, lang: Lang) -> &'static str {
    match tab {
        0 => t(lang, "Tin nhắn", "Messages"),
        1 => t(lang, "Bạn bè", "Contacts"),
        2 => t(lang, "Thông báo", "Notifications"),
        4 => t(lang, "Tin nhắn thu hồi & Thùng rác", "Recalled & Trash"),
        _ => t(lang, "Tin nhắn", "Messages"),
    }
}

fn format_badge(n: i64) -> Option<String> {
    if n <= 0 {
        None
    } else if n > 99 {
        Some("99+".to_string())
    } else {
        Some(n.to_string())
    }
}

#[allow(clippy::too_many_arguments)]
fn rail_nav_btn(
    id: &'static str,
    tooltip: &'static str,
    kind: IconKind,
    icon_size: f32,
    radius_px: f32,
    active: bool,
    studio: bool,
    badge: Option<String>,
    subtle_badge: bool,
    pal: Palette,
    on_click: impl Fn(&mut Window, &mut App) + 'static,
) -> AnyElement {
    let light_ink_rgb = pal.rail_ink_rgb;
    let (bg, border, icon_color, hover_bg) = if studio {
        if active {
            (
                if pal.is_dark {
                    pal.accent_soft
                } else {
                    pal.rail_active
                },
                if pal.is_dark {
                    hexa(pal.accent_rgb, 0.48)
                } else {
                    hexa(light_ink_rgb, 0.34)
                },
                if pal.is_dark {
                    pal.accent_fg
                } else {
                    pal.rail_ink
                },
                if pal.is_dark {
                    hexa(pal.accent_rgb, 0.24)
                } else {
                    pal.rail_active
                },
            )
        } else {
            (
                if pal.is_dark {
                    hexa(pal.accent_rgb, 0.09)
                } else {
                    hexa(light_ink_rgb, 0.14)
                },
                if pal.is_dark {
                    hexa(pal.accent_rgb, 0.20)
                } else {
                    hexa(light_ink_rgb, 0.24)
                },
                if pal.is_dark {
                    pal.accent_fg
                } else {
                    pal.rail_ink
                },
                if pal.is_dark {
                    hexa(pal.accent_rgb, 0.22)
                } else {
                    hexa(light_ink_rgb, 0.22)
                },
            )
        }
    } else if active {
        (
            pal.rail_active,
            if pal.is_dark {
                pal.accent_border
            } else {
                hexa(light_ink_rgb, 0.24)
            },
            if pal.is_dark {
                pal.accent_fg
            } else {
                pal.rail_ink
            },
            pal.rail_active,
        )
    } else {
        (
            gpui::transparent_black(),
            gpui::transparent_black(),
            pal.rail_fg,
            pal.rail_hover,
        )
    };

    let mut btn = div()
        .id(id)
        .relative()
        .size(px(42.0))
        .rounded(px(radius_px))
        .bg(bg)
        .border_1()
        .border_color(border)
        .flex()
        .items_center()
        .justify_center()
        .flex_shrink_0()
        .cursor_pointer()
        .hover(move |s| s.bg(hover_bg))
        .tooltip(move |window, cx| Tooltip::new(tooltip).build(window, cx))
        .on_click(move |_, window, cx| {
            cx.stop_propagation();
            on_click(window, cx);
        })
        .child(icon(kind, icon_size, icon_color));

    if let Some(label) = badge {
        if subtle_badge {
            let (badge_bg, badge_fg) = if pal.is_dark {
                (pal.surface3, pal.muted)
            } else {
                (hexa(pal.rail_ink_rgb, 0.22), pal.rail_ink)
            };
            btn = btn.child(
                div()
                    .absolute()
                    .top(px(2.0))
                    .right(px(2.0))
                    .child(
                        count_badge(label, badge_bg, badge_fg, false)
                            .h(px(15.0))
                            .min_w(px(15.0))
                            .text_size(px(9.0))
                            .line_height(px(9.0)),
                    ),
            );
        } else {
            btn = btn.child(
                div()
                    .absolute()
                    .top(px(1.0))
                    .right(px(1.0))
                    .child(
                        count_badge(label, pal.badge, hex(0xffffff), true)
                            .border_1()
                            .border_color(pal.rail),
                    ),
            );
        }
    }

    btn.into_any_element()
}

/// Dựng thanh điều hướng dọc 64px bên trái (đúng 4 tab + avatar trên cùng + Thiết lập dưới cùng).
pub fn render_rail(store: &Entity<AppStore>, _window: &mut Window, cx: &mut App) -> AnyElement {
    let (
        lang,
        pal,
        my_uid,
        avatar,
        me_name,
        current_tab,
        total_unread,
        unseen_notifs,
        trash_count,
        settings_open,
        account_switcher_open,
        saved_accounts_count,
        has_update_notice,
        update_ready,
        update_version,
        active_platform,
        zalo_logged_in,
        line_logged_in,
        line_me_name,
        line_unread,
        line_rail_tab,
        line_unseen_notifs,
        line_recalled_trash_count,
        line_account_modal_open,
        line_accounts_count,
    ) = {
        let s = store.read(cx);
        let pal = palette(&s.shell_settings.theme);
        let avatar = if s.me.avatar.is_empty() {
            s.qr_avatar.clone()
        } else {
            s.me.avatar.clone()
        };
        let trash_count = s
            .hidden_msgs_cache
            .iter()
            .filter(|item| item.trashed)
            .count() as i64;
        let has_update_notice = s.update_state.has_update_notice();
        let update_ready = matches!(
            s.update_state.phase,
            crate::system::updater::UpdatePhase::ReadyToRestart { .. }
        );
        let update_version = s.update_state.available_version().map(str::to_string);
        (
            s.lang(),
            pal,
            s.my_uid.clone(),
            avatar,
            s.me.name.clone(),
            s.rail_tab,
            s.unread_total(),
            s.unread_notifications_count() as i64,
            trash_count,
            s.settings_open,
            s.account_switcher_open,
            s.saved_accounts.len(),
            has_update_notice,
            update_ready,
            update_version,
            s.active_platform,
            s.logged_in,
            s.line_logged_in,
            s.line_profile
                .as_ref()
                .map(|p| p.name.trim().to_string())
                .unwrap_or_default(),
            s.line_unread_total,
            s.line_rail_tab,
            s.line_unseen_notifs,
            s.line_recalled_count + s.line_trash_count,
            s.line_account_modal_open,
            s.line_accounts.len(),
        )
    };
    let (tg_logged_in, tg_me_name, tg_unread, tg_rail_tab, tg_unseen_notifs, tg_deleted_trash_count) = {
        let s = store.read(cx);
        (
            s.tg_logged_in,
            s.tg_profile
                .as_ref()
                .map(|p| p.display_name())
                .unwrap_or_default(),
            s.tg_unread_total,
            s.tg_rail_tab,
            s.tg_unseen_notifs,
            s.tg_deleted_count + s.tg_trash_count,
        )
    };
    let is_zalo = active_platform == crate::app::store::PlatformKind::Zalo;
    let is_line = active_platform == crate::app::store::PlatformKind::Line;
    let is_tg = active_platform == crate::app::store::PlatformKind::Telegram;
    let active_tab_index: usize = if is_line {
        line_rail_tab as usize
    } else if is_tg {
        tg_rail_tab as usize
    } else {
        current_tab
    };
    let chat_badge_count = if is_line {
        line_unread
    } else if is_tg {
        tg_unread
    } else {
        total_unread
    };
    let notif_badge_count = if is_line {
        line_unseen_notifs
    } else if is_tg {
        tg_unseen_notifs
    } else {
        unseen_notifs
    };
    let trash_badge_count = if is_line {
        line_recalled_trash_count
    } else if is_tg {
        tg_deleted_trash_count
    } else {
        trash_count
    };
    let acct_open_any = if is_line {
        line_account_modal_open
    } else {
        account_switcher_open
    };
    let acct_count_any = if is_line {
        line_accounts_count
    } else {
        saved_accounts_count
    };

    let use_tg_identity = (is_tg && tg_logged_in)
        || (!zalo_logged_in && !line_logged_in && tg_logged_in);
    let use_line_identity = (is_line && line_logged_in) || (!zalo_logged_in && line_logged_in);
    let display_name = if use_tg_identity && !tg_me_name.is_empty() {
        tg_me_name.clone()
    } else if use_line_identity && !line_me_name.is_empty() {
        line_me_name.clone()
    } else if me_name.trim().is_empty() {
        "DPChat".to_string()
    } else {
        me_name.clone()
    };
    let display_avatar = if use_line_identity || use_tg_identity {
        String::new()
    } else {
        avatar.clone()
    };

    // Avatar chính mình 42×42 (tự hiển thị đúng theo tài khoản Zalo hoặc LINE đang dùng).
    let st_me = store.clone();
    let uid_click = my_uid;
    let name_click = me_name;
    let av_click = avatar.clone();
    let me_ring = if pal.is_dark {
        pal.accent_border
    } else {
        hexa(pal.rail_ink_rgb, 0.35)
    };
    let me_tip = SharedString::from(display_name.clone());
    let me_btn = div()
        .id("rail-me")
        .relative()
        .size(px(42.0))
        .mb(px(8.0))
        .rounded_full()
        .border_1()
        .border_color(me_ring)
        .flex()
        .items_center()
        .justify_center()
        .flex_shrink_0()
        .cursor_pointer()
        .hover(move |s| s.bg(pal.rail_hover))
        .tooltip(move |window, cx| Tooltip::new(me_tip.clone()).build(window, cx))
        .on_click(move |_, _, cx| {
            cx.stop_propagation();
            if use_line_identity {
                crate::app::line_actions::line_open_account_modal(st_me.clone(), cx);
                return;
            }
            social_actions::open_person_card(
                st_me.clone(),
                api::GroupMember {
                    uid: uid_click.clone(),
                    name: name_click.clone(),
                    avatar: av_click.clone(),
                    ..Default::default()
                },
                cx,
            );
        })
        .child(render_avatar(
            store,
            &display_avatar,
            &display_name,
            40.0,
            false,
            pal,
            cx,
        ));

    // Tab 0: Tin nhắn (tự nhận diện Zalo hoặc LINE đang chọn; click đúp đặt lại bộ lọc & cuộn đầu)
    let st0 = store.clone();
    let tab_chat = rail_nav_btn(
        "rail-tab-chat",
        rail_tab_label(0, lang),
        IconKind::Chat,
        20.0,
        13.0,
        active_tab_index == 0,
        false,
        format_badge(chat_badge_count),
        false,
        pal,
        move |_, cx| {
            static LAST_CLICK: OnceLock<Mutex<Option<Instant>>> = OnceLock::new();
            let now = Instant::now();
            let is_double = LAST_CLICK
                .get_or_init(|| Mutex::new(None))
                .lock()
                .ok()
                .map(|mut guard| {
                    let hit = guard
                        .as_ref()
                        .is_some_and(|prev| now.duration_since(*prev) <= Duration::from_millis(450));
                    if hit {
                        *guard = None;
                    } else {
                        *guard = Some(now);
                    }
                    hit
                })
                .unwrap_or(false);
            if st0.read(cx).active_platform == crate::app::store::PlatformKind::Line {
                crate::app::line_actions::line_set_rail_tab(st0.clone(), 0, cx);
                if is_double {
                    crate::app::line_actions::line_set_chat_filter(st0.clone(), 0, cx);
                }
                return;
            }
            if st0.read(cx).active_platform == crate::app::store::PlatformKind::Telegram {
                crate::app::telegram_actions::set_rail_tab(st0.clone(), 0, cx);
                if is_double {
                    st0.update(cx, |s, cx| {
                        s.tg_active_folder_id = 0;
                        s.tg_show_archived = false;
                        cx.notify();
                    });
                }
                return;
            }
            st0.update(cx, |s, cx| {
                let was_chat = s.rail_tab == 0;
                s.chat_menu = false;
                s.show_info = false;
                s.rail_tab = 0;
                if was_chat && is_double {
                    s.stranger_filter = false;
                    cx.emit(AppEvent::ScrollSidebarTop);
                }
                cx.notify();
            });
        },
    );

    // Tab 1: Danh bạ / Bạn bè (tự nhận diện Zalo hoặc LINE đang chọn)
    let st1 = store.clone();
    let tab_contacts = rail_nav_btn(
        "rail-tab-contacts",
        rail_tab_label(1, lang),
        IconKind::UserPlus,
        20.0,
        13.0,
        active_tab_index == 1,
        false,
        None,
        false,
        pal,
        move |_, cx| {
            if st1.read(cx).active_platform == crate::app::store::PlatformKind::Line {
                crate::app::line_actions::line_set_rail_tab(st1.clone(), 1, cx);
                return;
            }
            if st1.read(cx).active_platform == crate::app::store::PlatformKind::Telegram {
                crate::app::telegram_actions::set_rail_tab(st1.clone(), 1, cx);
                return;
            }
            st1.update(cx, |s, cx| {
                s.chat_menu = false;
                s.show_info = false;
                s.rail_tab = 1;
                cx.notify();
            });
            social_actions::load_contacts_now(st1.clone(), cx);
            social_actions::load_friend_requests_now(st1.clone(), cx);
        },
    );

    // Tab 2: Thông báo (tự nhận diện Zalo hoặc LINE đang chọn)
    let st2 = store.clone();
    let tab_notifs = rail_nav_btn(
        "rail-tab-notifs",
        rail_tab_label(2, lang),
        IconKind::Bell,
        20.0,
        13.0,
        active_tab_index == 2,
        false,
        format_badge(notif_badge_count),
        false,
        pal,
        move |_, cx| {
            if st2.read(cx).active_platform == crate::app::store::PlatformKind::Line {
                crate::app::line_actions::line_set_rail_tab(st2.clone(), 2, cx);
                return;
            }
            if st2.read(cx).active_platform == crate::app::store::PlatformKind::Telegram {
                crate::app::telegram_actions::set_rail_tab(st2.clone(), 2, cx);
                return;
            }
            st2.update(cx, |s, cx| {
                s.chat_menu = false;
                s.show_info = false;
                s.rail_tab = 2;
                cx.notify();
            });
            social_actions::load_notifications_now(st2.clone(), cx);
        },
    );

    // Tab 4: Tin nhắn thu hồi & Thùng rác (tự nhận diện Zalo hoặc LINE đang chọn)
    let st4 = store.clone();
    let tab_trash = rail_nav_btn(
        "rail-tab-trash",
        rail_tab_label(4, lang),
        IconKind::History,
        20.0,
        13.0,
        active_tab_index == 4,
        false,
        format_badge(trash_badge_count),
        true,
        pal,
        move |_, cx| {
            if st4.read(cx).active_platform == crate::app::store::PlatformKind::Line {
                crate::app::line_actions::line_set_rail_tab(st4.clone(), 4, cx);
                return;
            }
            if st4.read(cx).active_platform == crate::app::store::PlatformKind::Telegram {
                crate::app::telegram_actions::set_rail_tab(st4.clone(), 4, cx);
                return;
            }
            st4.update(cx, |s, cx| {
                s.chat_menu = false;
                s.show_info = false;
                s.rail_tab = 4;
                cx.notify();
            });
            chat_actions::refresh_hidden_msgs_now(st4.clone(), cx);
        },
    );

    // Dưới cùng: duy nhất nút Thiết lập DPChat (42×42 bo 11px)
    // Khi có phiên bản mới: hiện chấm tròn tinh tế 8px góc trên-phải (viền cắt trùng nền rail),
    // bấm vào sẽ nhảy thẳng tới tab Hệ thống để cập nhật ngay.
    let st_settings = store.clone();
    let settings_tooltip: SharedString = match update_version.as_deref() {
        Some(ver) if has_update_notice => {
            if lang.is_en() {
                format!("Settings · Update v{ver} available").into()
            } else {
                format!("Thiết lập · Có bản cập nhật v{ver}").into()
            }
        }
        _ => t(lang, "Thiết lập", "Settings").into(),
    };
    let light_ink_rgb = pal.rail_ink_rgb;
    let (set_bg, set_border, set_icon_color, set_hover_bg) = if settings_open {
        (
            if pal.is_dark {
                pal.accent_soft
            } else {
                pal.rail_active
            },
            if pal.is_dark {
                hexa(pal.accent_rgb, 0.48)
            } else {
                hexa(light_ink_rgb, 0.34)
            },
            if pal.is_dark {
                pal.accent_fg
            } else {
                pal.rail_ink
            },
            if pal.is_dark {
                hexa(pal.accent_rgb, 0.24)
            } else {
                pal.rail_active
            },
        )
    } else {
        (
            if pal.is_dark {
                hexa(pal.accent_rgb, 0.09)
            } else {
                hexa(light_ink_rgb, 0.14)
            },
            if pal.is_dark {
                hexa(pal.accent_rgb, 0.20)
            } else {
                hexa(light_ink_rgb, 0.24)
            },
            if pal.is_dark {
                pal.accent_fg
            } else {
                pal.rail_ink
            },
            if pal.is_dark {
                hexa(pal.accent_rgb, 0.22)
            } else {
                hexa(light_ink_rgb, 0.22)
            },
        )
    };
    let mut btn_settings = div()
        .id("rail-btn-settings")
        .relative()
        .size(px(42.0))
        .rounded(px(11.0))
        .bg(set_bg)
        .border_1()
        .border_color(set_border)
        .flex()
        .items_center()
        .justify_center()
        .flex_shrink_0()
        .cursor_pointer()
        .hover(move |s| s.bg(set_hover_bg))
        .tooltip(move |window, cx| Tooltip::new(settings_tooltip.clone()).build(window, cx))
        .on_click(move |_, _, cx| {
            cx.stop_propagation();
            st_settings.update(cx, |s, cx| {
                s.close_popovers();
                if s.update_state.has_update_notice() {
                    s.settings_target_tab = Some(3);
                } else {
                    s.settings_target_tab = None;
                }
                s.settings_open = true;
                cx.notify();
            });
        })
        .child(icon(IconKind::Settings, 19.0, set_icon_color));

    if has_update_notice {
        let dot_color = if update_ready {
            pal.green
        } else if pal.is_dark {
            pal.accent
        } else {
            hex(0x34d399)
        };
        btn_settings = btn_settings.child(
            div()
                .absolute()
                .top(px(5.0))
                .right(px(5.0))
                .size(px(9.0))
                .rounded_full()
                .bg(dot_color)
                .border_2()
                .border_color(pal.rail),
        );
    }

    let st_acct = store.clone();
    let acct_tip = SharedString::from(if is_line {
        t(lang, "Chuyển tài khoản LINE (PIN)", "Switch LINE account (PIN)")
    } else {
        t(lang, "Chuyển tài khoản Zalo", "Switch Zalo account")
    });
    let (acct_bg, acct_border, acct_icon_color, acct_hover_bg) = if acct_open_any {
        (
            if pal.is_dark {
                pal.accent_soft
            } else {
                hexa(light_ink_rgb, 0.22)
            },
            if pal.is_dark {
                pal.accent_border
            } else {
                hexa(light_ink_rgb, 0.40)
            },
            if pal.is_dark {
                pal.accent_fg
            } else {
                pal.rail_ink
            },
            if pal.is_dark {
                pal.accent_soft
            } else {
                hexa(light_ink_rgb, 0.28)
            },
        )
    } else {
        (
            if pal.is_dark {
                pal.surface2
            } else {
                hexa(light_ink_rgb, 0.14)
            },
            if pal.is_dark {
                pal.border
            } else {
                hexa(light_ink_rgb, 0.24)
            },
            if pal.is_dark {
                pal.text2
            } else {
                pal.rail_ink
            },
            if pal.is_dark {
                pal.surface3
            } else {
                hexa(light_ink_rgb, 0.22)
            },
        )
    };
    let mut btn_accounts = div()
        .id("rail-btn-accounts")
        .relative()
        .size(px(42.0))
        .rounded(px(11.0))
        .bg(acct_bg)
        .border_1()
        .border_color(acct_border)
        .flex()
        .items_center()
        .justify_center()
        .flex_shrink_0()
        .cursor_pointer()
        .hover(move |s| s.bg(acct_hover_bg))
        .tooltip(move |window, cx| Tooltip::new(acct_tip.clone()).build(window, cx))
        .on_click(move |_, _, cx| {
            cx.stop_propagation();
            if st_acct.read(cx).active_platform == crate::app::store::PlatformKind::Line {
                crate::app::line_actions::line_open_account_modal(st_acct.clone(), cx);
            } else {
                social_actions::open_account_switcher(st_acct.clone(), cx);
            }
        })
        .child(icon(IconKind::Users, 18.0, acct_icon_color));

    if acct_count_any > 1 {
        btn_accounts = btn_accounts.child(
            div()
                .absolute()
                .top(px(-3.0))
                .right(px(-3.0))
                .min_w(px(17.0))
                .h(px(17.0))
                .px(px(4.0))
                .rounded_full()
                .bg(pal.accent)
                .border_2()
                .border_color(pal.rail)
                .flex()
                .items_center()
                .justify_center()
                .text_size(px(9.5))
                .font_weight(gpui::FontWeight::BOLD)
                .text_color(pal.accent_ink)
                .child(acct_count_any.to_string()),
        );
    }

    let _ = rail_tab_label(current_tab, lang);

    // Cụm chuyển nhanh nền tảng (Zalo / LINE) — gọn đẹp ngay trên thanh Rail bên trái
    let st_plat_zalo = store.clone();
    let st_plat_line = store.clone();

    let mut btn_plat_zalo = div()
        .id("rail-platform-zalo")
        .relative()
        .size(px(38.0))
        .rounded_full()
        .bg(if is_zalo {
            hexa(0x0068FF, 1.0)
        } else {
            pal.rail_hover
        })
        .border_1()
        .border_color(if is_zalo {
            hexa(0x3B9EFF, 1.0)
        } else {
            gpui::transparent_black()
        })
        .flex()
        .items_center()
        .justify_center()
        .text_size(px(9.5))
        .font_weight(gpui::FontWeight::BOLD)
        .text_color(if is_zalo {
            hexa(0xffffff, 1.0)
        } else {
            pal.rail_ink
        })
        .cursor_pointer()
        .tooltip(move |window, cx| Tooltip::new("Zalo").build(window, cx))
        .on_click(move |_, _, cx| {
            cx.stop_propagation();
            crate::app::line_actions::switch_platform(
                st_plat_zalo.clone(),
                crate::app::store::PlatformKind::Zalo,
                cx,
            );
        })
        .child("Zalo");
    if total_unread > 0 && !is_zalo {
        btn_plat_zalo = btn_plat_zalo.child(
            div()
                .absolute()
                .top(px(-2.0))
                .right(px(-2.0))
                .min_w(px(16.0))
                .h(px(16.0))
                .px(px(3.5))
                .rounded_full()
                .bg(gpui::rgb(0xef4444))
                .flex()
                .items_center()
                .justify_center()
                .text_size(px(9.0))
                .font_weight(gpui::FontWeight::BOLD)
                .text_color(gpui::rgb(0xffffff))
                .child(format!("{}", total_unread.min(99))),
        );
    }

    let mut btn_plat_line = div()
        .id("rail-platform-line")
        .relative()
        .size(px(38.0))
        .rounded_full()
        .bg(if is_line {
            hexa(0x06C755, 1.0)
        } else {
            pal.rail_hover
        })
        .border_1()
        .border_color(if is_line {
            hexa(0x34D399, 1.0)
        } else {
            gpui::transparent_black()
        })
        .flex()
        .items_center()
        .justify_center()
        .text_size(px(9.5))
        .font_weight(gpui::FontWeight::BOLD)
        .text_color(if is_line {
            hexa(0xffffff, 1.0)
        } else {
            pal.rail_ink
        })
        .cursor_pointer()
        .tooltip(move |window, cx| Tooltip::new("LINE Cá Nhân").build(window, cx))
        .on_click(move |_, _, cx| {
            cx.stop_propagation();
            crate::app::line_actions::switch_platform(
                st_plat_line.clone(),
                crate::app::store::PlatformKind::Line,
                cx,
            );
        })
        .child("LINE");
    if line_unread > 0 {
        btn_plat_line = btn_plat_line.child(
            div()
                .absolute()
                .top(px(-2.0))
                .right(px(-2.0))
                .min_w(px(16.0))
                .h(px(16.0))
                .px(px(3.5))
                .rounded_full()
                .bg(gpui::rgb(0xef4444))
                .flex()
                .items_center()
                .justify_center()
                .text_size(px(9.0))
                .font_weight(gpui::FontWeight::BOLD)
                .text_color(gpui::rgb(0xffffff))
                .child(format!("{}", line_unread.min(99))),
        );
    }

    let st_plat_tg = store.clone();
    let mut btn_plat_tg = div()
        .id("rail-platform-telegram")
        .relative()
        .size(px(38.0))
        .rounded_full()
        .bg(if is_tg {
            hexa(0x2AABEE, 1.0)
        } else {
            pal.rail_hover
        })
        .border_1()
        .border_color(if is_tg {
            hexa(0x64B5F6, 1.0)
        } else {
            gpui::transparent_black()
        })
        .flex()
        .items_center()
        .justify_center()
        .text_size(px(10.5))
        .font_weight(gpui::FontWeight::BOLD)
        .text_color(if is_tg {
            hexa(0xffffff, 1.0)
        } else {
            pal.rail_ink
        })
        .cursor_pointer()
        .tooltip(move |window, cx| Tooltip::new("Telegram PC").build(window, cx))
        .on_click(move |_, _, cx| {
            cx.stop_propagation();
            crate::app::line_actions::switch_platform(
                st_plat_tg.clone(),
                crate::app::store::PlatformKind::Telegram,
                cx,
            );
        })
        .child("TG");
    if tg_unread > 0 {
        btn_plat_tg = btn_plat_tg.child(
            div()
                .absolute()
                .top(px(-2.0))
                .right(px(-2.0))
                .min_w(px(16.0))
                .h(px(16.0))
                .px(px(3.5))
                .rounded_full()
                .bg(gpui::rgb(0xef4444))
                .flex()
                .items_center()
                .justify_center()
                .text_size(px(9.0))
                .font_weight(gpui::FontWeight::BOLD)
                .text_color(gpui::rgb(0xffffff))
                .child(format!("{}", tg_unread.min(99))),
        );
    }

    div()
        .id("main-rail")
        .w(px(64.0))
        .h_full()
        .flex_shrink_0()
        .bg(pal.rail)
        .border_r_1()
        .border_color(pal.line_soft)
        .flex()
        .flex_col()
        .items_center()
        .py(px(12.0))
        .gap(px(5.0))
        .child(me_btn)
        .child(btn_plat_zalo)
        .child(btn_plat_line)
        .child(btn_plat_tg)
        .child(div().w(px(32.0)).h(px(1.0)).my(px(2.0)).bg(pal.line_soft))
        .child(tab_chat)
        .child(tab_contacts)
        .child(tab_notifs)
        .child(tab_trash)
        .child(div().flex_1())
        .child(btn_accounts)
        .child(btn_settings)
        .into_any_element()
}
