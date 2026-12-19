//! Hộp thoại Thiết lập DPChat trên GPUI (5 tab:
//! Chung · Riêng tư · Âm thanh · Phản hồi nhanh · Hệ thống) + modal Đồng bộ lịch sử.

use std::cell::Cell;
use std::path::PathBuf;
use std::rc::Rc;
use std::time::Duration;

use gpui::prelude::*;
use gpui::{
    AnyElement, App, AsyncApp, Bounds, Context, ElementId, Entity, FontWeight, ImageSource,
    MouseButton, ObjectFit, Pixels, Render, ScrollHandle, SharedString, Subscription, Window,
    canvas, div, img, linear_color_stop, linear_gradient, px, relative,
};
use gpui_component::Sizable as _;
use gpui_component::input::{Input, InputEvent, InputState};
use gpui_component::tooltip::Tooltip;
use serde_json::json;

use crate::app::{AppStore, call_actions, media_cache, open_external, social_actions, updater_actions};
use crate::i18n::{Lang, t};
use crate::system::updater::{self, UpdatePhase, UpdateState};
use crate::system::{SystemManager, sound, window_state};
use crate::ui::common::{action_btn, modal_backdrop, modal_header, pill_badge, vertical_scrollbar};
use crate::ui::icons::{IconKind, icon};
use crate::ui::theme::{Palette, hex, hexa, palette, sync_gpui_component_theme};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum SettingsTab {
    /// Nhóm 1 — Chung toàn ứng dụng
    General,
    Notifications,
    SyncStorage,
    System,
    /// Nhóm 2 — Nền tảng chat độc lập
    Zalo,
    Line,
    Telegram,
}

impl SettingsTab {
    fn from_index(idx: usize) -> Self {
        match idx {
            1 => Self::Notifications,
            2 => Self::SyncStorage,
            3 => Self::System,
            4 => Self::Zalo,
            5 => Self::Line,
            6 => Self::Telegram,
            _ => Self::General,
        }
    }

    fn general_tabs() -> [Self; 4] {
        [
            Self::General,
            Self::Notifications,
            Self::SyncStorage,
            Self::System,
        ]
    }

    fn platform_tabs() -> [Self; 3] {
        [Self::Zalo, Self::Line, Self::Telegram]
    }

    fn id(self) -> &'static str {
        match self {
            Self::General => "set-tab-general",
            Self::Notifications => "set-tab-notifications",
            Self::SyncStorage => "set-tab-sync-storage",
            Self::System => "set-tab-system",
            Self::Zalo => "set-tab-zalo",
            Self::Line => "set-tab-line",
            Self::Telegram => "set-tab-telegram",
        }
    }

    fn icon_kind(self) -> IconKind {
        match self {
            Self::General => IconKind::Sparkles,
            Self::Notifications => IconKind::Bell,
            Self::SyncStorage => IconKind::Sync,
            Self::System => IconKind::Shield,
            Self::Zalo => IconKind::Chat,
            Self::Line => IconKind::Users,
            Self::Telegram => IconKind::Send,
        }
    }

    fn label(self, lang: Lang) -> &'static str {
        match self {
            Self::General => t(lang, "Giao diện & hiển thị", "Appearance"),
            Self::Notifications => t(lang, "Thông báo & âm thanh", "Notifications & sound"),
            Self::SyncStorage => t(lang, "Đồng bộ & lưu trữ", "Sync & storage"),
            Self::System => t(lang, "Bảo mật & hệ thống", "Security & system"),
            Self::Zalo => "Zalo",
            Self::Line => "LINE",
            Self::Telegram => "Telegram",
        }
    }

    fn subtitle(self, lang: Lang) -> &'static str {
        match self {
            Self::General => t(
                lang,
                "Ngôn ngữ, giao diện sáng/tối, phông chữ, màu chủ đạo và soạn thảo",
                "Language, theme, fonts, primary color and composing",
            ),
            Self::Notifications => t(
                lang,
                "Thông báo desktop tổng, âm báo tin nhắn và nhạc chuông cuộc gọi",
                "Global desktop alerts, message tones and call ringtones",
            ),
            Self::SyncStorage => t(
                lang,
                "Tự động đồng bộ ngầm đa nền tảng, thư mục tải xuống và dữ liệu Portable",
                "Multi-platform silent startup sync, downloads and portable storage",
            ),
            Self::System => t(
                lang,
                "Khoá ứng dụng PIN 6 số, tự khởi động, khay hệ thống và cập nhật phiên bản",
                "6-digit App Lock, autostart, system tray and app updates",
            ),
            Self::Zalo => t(
                lang,
                "Tài khoản Zalo, lá chắn riêng tư, phản hồi nhanh và nhập dữ liệu Zalo cũ",
                "Zalo account, privacy shields, quick replies and legacy data import",
            ),
            Self::Line => t(
                lang,
                "Tài khoản LINE trực tiếp, mã hoá E2EE Letter Sealing, đồng bộ và bộ đệm LINE",
                "Direct LINE account, E2EE Letter Sealing, sync and media cache",
            ),
            Self::Telegram => t(
                lang,
                "Nền tảng sắp ra mắt (thuần Rust MTProto) — cấu hình sẵn sàng trước khi kích hoạt",
                "Upcoming platform (pure Rust MTProto) — pre-configured for future rollout",
            ),
        }
    }
}

fn apply_shell_patch(
    store: &Entity<AppStore>,
    patch: serde_json::Value,
    window: Option<&mut Window>,
    cx: &mut App,
) {
    let next = SystemManager::update_shell_settings(patch);
    let theme_now = next.theme.clone();
    crate::ui::theme::set_ui_font_pref(&next.font_family);
    crate::ui::theme::set_primary_color(&next.primary_color);
    store.update(cx, |s, cx| {
        s.shell_settings = next;
        cx.notify();
    });
    sync_gpui_component_theme(&theme_now, window, cx);
}

#[allow(clippy::too_many_arguments)]
fn grouped_toggle_row(
    id: &'static str,
    kind: IconKind,
    title: impl Into<SharedString>,
    desc: impl Into<SharedString>,
    checked: bool,
    disabled: bool,
    with_top_divider: bool,
    pal: Palette,
    on_toggle: impl Fn(bool, &mut Window, &mut App) + 'static,
) -> AnyElement {
    let switch_id = format!("{id}-sw");
    let cb = std::rc::Rc::new(on_toggle);
    let cb_sw = cb.clone();
    let mut row = div()
        .id(id)
        .w_full()
        .px(px(12.0))
        .py(px(7.0))
        .when(with_top_divider, |d| {
            d.border_t_1().border_color(pal.line_soft)
        })
        .flex()
        .items_center()
        .gap(px(10.0))
        .when(disabled, |d| d.opacity(0.55))
        .when(!disabled, |d| {
            d.cursor_pointer().hover(move |s| s.bg(pal.surface2))
        })
        .child(
            div()
                .size(px(26.0))
                .rounded(px(7.5))
                .bg(pal.accent_soft)
                .border_1()
                .border_color(pal.accent_border)
                .flex()
                .items_center()
                .justify_center()
                .flex_shrink_0()
                .child(icon(kind, 14.0, pal.accent_fg)),
        )
        .child(
            div()
                .flex_1()
                .min_w(px(0.0))
                .flex()
                .flex_col()
                .gap(px(2.0))
                .child(
                    div()
                        .text_size(px(13.0))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(pal.text)
                        .whitespace_normal()
                        .child(title.into()),
                )
                .child(
                    div()
                        .text_size(px(11.5))
                        .text_color(pal.muted)
                        .whitespace_normal()
                        .child(desc.into()),
                ),
        )
        .child(studio_switch(
            ElementId::Name(SharedString::from(switch_id)),
            checked,
            disabled,
            pal,
            move |next, window, cx| cb_sw(next, window, cx),
        ));
    if !disabled {
        row = row.on_click(move |_, window, cx| {
            cx.stop_propagation();
            cb(!checked, window, cx);
        });
    }
    row.into_any_element()
}

fn kbd_row(label: &'static str, keys: &'static str, pal: Palette) -> AnyElement {
    div()
        .flex_1()
        .min_w(px(0.0))
        .px(px(10.0))
        .py(px(7.0))
        .rounded(px(8.0))
        .bg(pal.surface2)
        .border_1()
        .border_color(pal.line_soft)
        .flex()
        .items_center()
        .justify_between()
        .gap(px(8.0))
        .child(
            div()
                .text_size(px(12.0))
                .text_color(pal.text2)
                .whitespace_nowrap()
                .truncate()
                .child(label),
        )
        .child(
            div()
                .px(px(6.5))
                .py(px(2.5))
                .rounded(px(5.0))
                .bg(pal.surface3)
                .border_1()
                .border_color(pal.border_strong)
                .text_size(px(10.5))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(pal.text)
                .whitespace_nowrap()
                .flex_shrink_0()
                .child(keys),
        )
        .into_any_element()
}

fn clean_inline_md(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut chars = s.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '*' && chars.peek() == Some(&'*') {
            chars.next();
            continue;
        }
        if c == '`' {
            continue;
        }
        out.push(c);
    }
    out
}

fn render_release_markdown(body: &str, pal: Palette, lang: Lang) -> AnyElement {
    let mut col = div().w_full().flex().flex_col().gap(px(5.0));
    let mut has_any = false;
    for raw_line in body.lines() {
        let line = raw_line.trim();
        if line.is_empty() || line == "---" || line == "***" {
            continue;
        }
        has_any = true;
        if let Some(rest) = line.strip_prefix("### ") {
            col = col.child(
                div()
                    .mt(px(4.0))
                    .text_size(px(12.0))
                    .font_weight(FontWeight::BOLD)
                    .text_color(pal.accent_fg)
                    .whitespace_normal()
                    .child(clean_inline_md(rest.trim())),
            );
        } else if let Some(rest) = line.strip_prefix("## ").or_else(|| line.strip_prefix("# ")) {
            col = col.child(
                div()
                    .mt(px(6.0))
                    .pb(px(3.0))
                    .border_b_1()
                    .border_color(pal.line_soft)
                    .text_size(px(12.5))
                    .font_weight(FontWeight::BOLD)
                    .text_color(pal.text)
                    .whitespace_normal()
                    .child(clean_inline_md(rest.trim())),
            );
        } else if let Some(rest) = line
            .strip_prefix("- ")
            .or_else(|| line.strip_prefix("* "))
            .or_else(|| line.strip_prefix("• "))
        {
            let cleaned = clean_inline_md(rest.trim());
            let lc = cleaned.to_ascii_lowercase();
            let (marker, marker_color) = if lc.starts_with("fix")
                || lc.contains("sửa")
                || lc.contains("khắc phục")
                || lc.contains("bug")
            {
                ("~", pal.accent_fg)
            } else if lc.starts_with("sec") || lc.contains("bảo mật") {
                ("!", pal.amber)
            } else {
                ("+", pal.green)
            };
            col = col.child(
                div()
                    .w_full()
                    .pl(px(4.0))
                    .flex()
                    .items_start()
                    .gap(px(7.0))
                    .child(
                        div()
                            .w(px(14.0))
                            .h(px(16.0))
                            .mt(px(1.0))
                            .rounded(px(4.0))
                            .bg(pal.surface2)
                            .flex()
                            .items_center()
                            .justify_center()
                            .text_size(px(10.5))
                            .font_weight(FontWeight::BOLD)
                            .text_color(marker_color)
                            .flex_shrink_0()
                            .child(marker),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(0.0))
                            .text_size(px(12.0))
                            .text_color(pal.text2)
                            .whitespace_normal()
                            .child(cleaned),
                    ),
            );
        } else {
            col = col.child(
                div()
                    .text_size(px(12.0))
                    .text_color(pal.muted)
                    .whitespace_normal()
                    .child(clean_inline_md(line)),
            );
        }
    }
    if !has_any {
        col = col.child(
            div()
                .text_size(px(12.0))
                .text_color(pal.muted)
                .child(t(
                    lang,
                    "Không có ghi chú phát hành chi tiết cho phiên bản này.",
                    "No detailed release notes for this version.",
                )),
        );
    }
    col.into_any_element()
}

fn footer_link(
    id: &'static str,
    label: &'static str,
    url: &'static str,
    pal: Palette,
) -> AnyElement {
    div()
        .id(id)
        .px(px(4.0))
        .py(px(2.0))
        .rounded(px(5.0))
        .text_size(px(11.5))
        .font_weight(FontWeight::MEDIUM)
        .text_color(pal.muted)
        .cursor_pointer()
        .hover(move |s| s.text_color(pal.text))
        .active(move |s| s.opacity(0.75))
        .on_click(move |_, _, cx| {
            cx.stop_propagation();
            open_external(url);
        })
        .child(label)
        .into_any_element()
}

fn studio_switch(
    id: impl Into<ElementId>,
    checked: bool,
    disabled: bool,
    pal: Palette,
    on_toggle: impl Fn(bool, &mut Window, &mut App) + 'static,
) -> AnyElement {
    let track_bg = if checked {
        pal.accent
    } else if pal.is_dark {
        hexa(0xffffff, 0.14)
    } else {
        pal.surface3
    };
    let track_border = if checked {
        pal.accent_border
    } else {
        pal.border_strong
    };

    let knob_bg = if checked {
        pal.accent_ink
    } else {
        hex(0xffffff)
    };

    let mut track = div()
        .id(id)
        .w(px(40.0))
        .h(px(22.0))
        .p(px(2.0))
        .rounded_full()
        .bg(track_bg)
        .border_1()
        .border_color(track_border)
        .flex()
        .items_center()
        .flex_shrink_0()
        .when(checked, |d| d.justify_end())
        .when(!checked, |d| d.justify_start())
        .when(disabled, |d| d.opacity(0.42))
        .when(!disabled, |d| d.cursor_pointer())
        .child(
            div()
                .size(px(16.0))
                .rounded_full()
                .bg(knob_bg)
                .shadow_sm(),
        );

    if !disabled {
        track = track.on_click(move |_, window, cx| {
            cx.stop_propagation();
            on_toggle(!checked, window, cx);
        });
    }

    track.into_any_element()
}

fn seg_btn(
    id: impl Into<ElementId>,
    opt_icon: Option<IconKind>,
    label: impl IntoElement,
    active: bool,
    pal: Palette,
    on_click: impl Fn(&mut Window, &mut App) + 'static,
) -> AnyElement {
    let (bg, fg, border) = if active {
        (
            if pal.is_dark {
                pal.accent_soft
            } else {
                pal.surface
            },
            if pal.is_dark {
                hex(0xffffff)
            } else {
                pal.accent_fg
            },
            if pal.is_dark {
                pal.accent_border
            } else {
                pal.border_strong
            },
        )
    } else {
        (
            gpui::transparent_black(),
            pal.muted,
            gpui::transparent_black(),
        )
    };
    let mut btn = div()
        .id(id)
        .flex_1()
        .min_w_0()
        .h(px(26.0))
        .px(px(7.0))
        .rounded(px(6.5))
        .bg(bg)
        .border_1()
        .border_color(border)
        .flex()
        .items_center()
        .justify_center()
        .gap(px(5.0))
        .text_size(px(12.0))
        .font_weight(if active {
            FontWeight::SEMIBOLD
        } else {
            FontWeight::MEDIUM
        })
        .text_color(fg)
        .whitespace_nowrap()
        .cursor_pointer()
        .hover(move |s| {
            if active {
                s
            } else {
                s.bg(pal.surface3).text_color(pal.text)
            }
        })
        .on_click(move |_, window, cx| {
            cx.stop_propagation();
            on_click(window, cx);
        });
    if let Some(ico) = opt_icon {
        btn = btn.child(icon(ico, 13.0, fg));
    }
    btn.child(label).into_any_element()
}

fn grouped_seg_row(
    kind: IconKind,
    title: &'static str,
    with_top_divider: bool,
    pal: Palette,
    options: Vec<AnyElement>,
) -> AnyElement {
    let pill_bg = if pal.is_dark {
        hexa(0x080c14, 0.55)
    } else {
        pal.surface2
    };
    let mut seg_wrap = div()
        .w(px(282.0))
        .flex_shrink_0()
        .flex()
        .items_center()
        .gap(px(3.0))
        .p(px(3.0))
        .rounded(px(9.0))
        .bg(pill_bg)
        .border_1()
        .border_color(pal.border);
    for opt in options {
        seg_wrap = seg_wrap.child(opt);
    }

    div()
        .w_full()
        .px(px(12.0))
        .py(px(5.5))
        .when(with_top_divider, |d| {
            d.border_t_1().border_color(pal.line_soft)
        })
        .flex()
        .items_center()
        .justify_between()
        .gap(px(10.0))
        .child(
            div()
                .flex()
                .items_center()
                .gap(px(9.0))
                .min_w_0()
                .child(
                    div()
                        .size(px(26.0))
                        .rounded(px(7.5))
                        .bg(pal.accent_soft)
                        .border_1()
                        .border_color(pal.accent_border)
                        .flex()
                        .items_center()
                        .justify_center()
                        .flex_shrink_0()
                        .child(icon(kind, 14.0, pal.accent_fg)),
                )
                .child(
                    div()
                        .text_size(px(12.5))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(pal.text)
                        .child(title),
                ),
        )
        .child(seg_wrap)
        .into_any_element()
}

#[allow(clippy::too_many_arguments)]
fn toggle_row(
    id: &'static str,
    kind: IconKind,
    title: impl Into<SharedString>,
    desc: impl Into<SharedString>,
    checked: bool,
    disabled: bool,
    pal: Palette,
    on_toggle: impl Fn(bool, &mut Window, &mut App) + 'static,
) -> AnyElement {
    let switch_id = format!("{id}-sw");
    let cb = std::rc::Rc::new(on_toggle);
    let cb_sw = cb.clone();
    let mut row = div()
        .id(id)
        .w_full()
        .px(px(12.0))
        .py(px(10.0))
        .rounded(px(12.0))
        .bg(pal.surface)
        .border_1()
        .border_color(pal.border)
        .flex()
        .items_center()
        .gap(px(11.0))
        .when(disabled, |d| d.opacity(0.55))
        .when(!disabled, |d| {
            d.cursor_pointer()
                .hover(move |s| s.border_color(pal.border_strong))
        })
        .child(
            div()
                .size(px(30.0))
                .rounded(px(8.0))
                .bg(pal.accent_soft)
                .border_1()
                .border_color(hexa(pal.accent_rgb, 0.24))
                .flex()
                .items_center()
                .justify_center()
                .flex_shrink_0()
                .child(icon(kind, 15.0, pal.accent_fg)),
        )
        .child(
            div()
                .flex_1()
                .min_w(px(0.0))
                .flex()
                .flex_col()
                .gap(px(2.0))
                .child(
                    div()
                        .text_size(px(13.0))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(pal.text)
                        .whitespace_normal()
                        .child(title.into()),
                )
                .child(
                    div()
                        .text_size(px(11.5))
                        .text_color(pal.muted)
                        .whitespace_normal()
                        .child(desc.into()),
                ),
        )
        .child(studio_switch(
            ElementId::Name(SharedString::from(switch_id)),
            checked,
            disabled,
            pal,
            move |next, window, cx| cb_sw(next, window, cx),
        ));
    if !disabled {
        row = row.on_click(move |_, window, cx| {
            cx.stop_propagation();
            cb(!checked, window, cx);
        });
    }
    row.into_any_element()
}

fn section_title(label: impl Into<SharedString>, pal: Palette) -> AnyElement {
    div()
        .px(px(2.0))
        .text_size(px(11.5))
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(pal.muted)
        .child(label.into())
        .into_any_element()
}

// ---------------------------------------------------------------------------
// SettingsModalView (GPUI Entity)
// ---------------------------------------------------------------------------

pub struct SettingsModalView {
    store: Entity<AppStore>,
    tab: SettingsTab,
    was_open: bool,
    sound_sub: usize, // 0 = Nhạc chuông, 1 = Thông báo
    playing_file: Option<String>,
    playing_seq: u64,
    pin_input: Entity<InputState>,
    qr_input: Entity<InputState>,
    qr_edit_input: Entity<InputState>,
    editing_qr_idx: Option<usize>,
    release_preview_open: bool,
    release_diff_only: bool,
    selected_release_tag: Option<String>,
    font_dropdown_open: bool,
    font_closed_at: Option<std::time::Instant>,
    sidebar_config_open: bool,
    sidebar_preview_unread: bool,
    primary_hex_open: bool,
    hex_closed_at: Option<std::time::Instant>,
    primary_hex_input: Entity<InputState>,
    tg_nuc_2fa_input: Entity<InputState>,
    slash_key_input: Entity<InputState>,
    slash_title_input: Entity<InputState>,
    slash_body_input: Entity<InputState>,
    picker_h: f32,
    picker_s: f32,
    picker_v: f32,
    picker_drag_sv: bool,
    picker_drag_hue: bool,
    sv_bounds: Rc<Cell<Bounds<Pixels>>>,
    hue_bounds: Rc<Cell<Bounds<Pixels>>>,
    account_display_seen: Option<bool>,
    account_seen_loading: bool,
    account_seen_saving: bool,
    account_seen_loaded_gen: u64,
    last_lang: Lang,
    body_scroll: ScrollHandle,
    _subs: Vec<Subscription>,
}

impl SettingsModalView {
    pub fn new(store: Entity<AppStore>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        sound::prepare(&sound::sounds_dir());

        let lang = store.read(cx).lang();
        let pin_input = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder(t(lang, "Nhập 4 chữ số (vd 1234)", "Enter 4 digits (e.g. 1234)"))
                .masked(true)
        });
        let qr_input = cx.new(|cx| {
            InputState::new(window, cx).placeholder(t(
                lang,
                "Thêm câu phản hồi nhanh mới (tối đa 5 câu)…",
                "Add a new quick reply (up to 5)…",
            ))
        });
        let qr_edit_input = cx.new(|cx| {
            InputState::new(window, cx).placeholder(t(
                lang,
                "Nhập nội dung phản hồi nhanh…",
                "Enter quick reply message…",
            ))
        });
        let primary_hex_input = cx.new(|cx| InputState::new(window, cx).placeholder("#0b7cff"));
        let tg_nuc_2fa_input = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("Nhập mật khẩu 2FA Telegram cho NUC…")
                .masked(true)
        });
        let slash_key_input =
            cx.new(|cx| InputState::new(window, cx).placeholder("Phím tắt (vd: stk, chao)"));
        let slash_title_input =
            cx.new(|cx| InputState::new(window, cx).placeholder("Tiêu đề ngắn…"));
        let slash_body_input = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("Nội dung mẫu (hỗ trợ {date}, {time}, {datetime}, {day})…")
        });

        let mut subs = Vec::new();
        subs.push(cx.observe(&store, |this, store, cx| {
            if !store.read(cx).settings_open {
                if this.playing_file.is_some() {
                    sound::stop_preview();
                    this.playing_file = None;
                }
                let was_drag = this.picker_drag_sv || this.picker_drag_hue;
                this.picker_drag_sv = false;
                this.picker_drag_hue = false;
                if was_drag {
                    let rgb = crate::ui::theme::hsv_to_rgb(
                        this.picker_h,
                        this.picker_s,
                        this.picker_v,
                    );
                    let norm = format!("#{rgb:06x}");
                    apply_shell_patch(&store, json!({ "primary_color": norm }), None, cx);
                }
                this.editing_qr_idx = None;
                this.release_preview_open = false;
                this.font_dropdown_open = false;
                this.sidebar_config_open = false;
                this.primary_hex_open = false;
            }
            cx.notify();
        }));
        subs.push(cx.subscribe_in(
            &pin_input,
            window,
            |this, _, ev: &InputEvent, window, cx| {
                if matches!(ev, InputEvent::PressEnter { .. }) {
                    this.submit_hidden_pin(window, cx);
                }
            },
        ));
        subs.push(cx.subscribe_in(
            &qr_input,
            window,
            |this, _, ev: &InputEvent, window, cx| {
                if matches!(ev, InputEvent::PressEnter { .. }) {
                    this.add_quick_reply(window, cx);
                }
            },
        ));
        subs.push(cx.subscribe_in(
            &qr_edit_input,
            window,
            |this, _, ev: &InputEvent, window, cx| {
                if matches!(ev, InputEvent::PressEnter { .. }) {
                    this.commit_edit_quick_reply(window, cx);
                }
            },
        ));
        subs.push(cx.subscribe_in(
            &primary_hex_input,
            window,
            |this, _, ev: &InputEvent, window, cx| {
                if matches!(ev, InputEvent::PressEnter { .. }) {
                    this.commit_primary_hex(window, cx);
                }
            },
        ));

        Self {
            store,
            tab: SettingsTab::General,
            was_open: false,
            sound_sub: 0,
            playing_file: None,
            playing_seq: 0,
            pin_input,
            qr_input,
            qr_edit_input,
            editing_qr_idx: None,
            release_preview_open: false,
            release_diff_only: true,
            selected_release_tag: None,
            font_dropdown_open: false,
            font_closed_at: None,
            sidebar_config_open: false,
            sidebar_preview_unread: true,
            primary_hex_open: false,
            hex_closed_at: None,
            primary_hex_input,
            tg_nuc_2fa_input,
            slash_key_input,
            slash_title_input,
            slash_body_input,
            picker_h: 212.0,
            picker_s: 0.96,
            picker_v: 1.0,
            picker_drag_sv: false,
            picker_drag_hue: false,
            sv_bounds: Rc::new(Cell::new(Bounds::default())),
            hue_bounds: Rc::new(Cell::new(Bounds::default())),
            account_display_seen: None,
            account_seen_loading: false,
            account_seen_saving: false,
            account_seen_loaded_gen: 0,
            last_lang: lang,
            body_scroll: ScrollHandle::new(),
            _subs: subs,
        }
    }

    fn load_account_display_seen(&mut self, force: bool, cx: &mut Context<Self>) {
        let (logged_in, sess_gen) = {
            let s = self.store.read(cx);
            (s.logged_in, s.session_gen)
        };
        if !logged_in {
            self.account_display_seen = None;
            self.account_seen_loading = false;
            return;
        }
        if self.account_seen_loading || (!force && self.account_seen_loaded_gen == sess_gen) {
            return;
        }
        self.account_seen_loading = true;
        cx.notify();
        let store = self.store.clone();
        cx.spawn(async move |this, cx| {
            let res = crate::app::spawn_bg(async move { crate::api::get_account_display_seen().await })
                .await
                .unwrap_or_else(|e| Err(e.to_string()));
            let _ = this.update(cx, |view, cx| {
                let valid = {
                    let s = store.read(cx);
                    s.logged_in && s.session_gen == sess_gen
                };
                view.account_seen_loading = false;
                if valid {
                    view.account_seen_loaded_gen = sess_gen;
                    if let Ok(val) = res {
                        view.account_display_seen = Some(val);
                        apply_shell_patch(
                            &store,
                            json!({ "account_display_seen": val }),
                            None,
                            cx,
                        );
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn toggle_account_display_seen(&mut self, next: bool, cx: &mut Context<Self>) {
        let (logged_in, sess_gen, lang) = {
            let s = self.store.read(cx);
            (s.logged_in, s.session_gen, s.lang())
        };
        if !logged_in || self.account_seen_saving {
            return;
        }
        let prev = self.account_display_seen;
        self.account_display_seen = Some(next);
        self.account_seen_saving = true;
        apply_shell_patch(
            &self.store,
            json!({ "account_display_seen": next }),
            None,
            cx,
        );
        cx.notify();
        let store = self.store.clone();
        cx.spawn(async move |this, cx| {
            let res = crate::app::spawn_bg(async move {
                crate::api::set_account_display_seen(next).await
            })
            .await
            .unwrap_or_else(|e| Err(e.to_string()));
            let _ = this.update(cx, |view, cx| {
                view.account_seen_saving = false;
                let valid = {
                    let s = store.read(cx);
                    s.logged_in && s.session_gen == sess_gen
                };
                if !valid {
                    cx.notify();
                    return;
                }
                match res {
                    Ok(()) => {
                        view.account_display_seen = Some(next);
                        view.account_seen_loaded_gen = sess_gen;
                        store.update(cx, |s, cx| {
                            let msg = if next {
                                t(
                                    lang,
                                    "Đã bật hiển thị trạng thái \"Đã xem\" trên tài khoản Zalo",
                                    "Enabled \"Seen\" status on your Zalo account",
                                )
                            } else {
                                t(
                                    lang,
                                    "Đã tắt hiển thị trạng thái \"Đã xem\" trên tài khoản Zalo",
                                    "Disabled \"Seen\" status on your Zalo account",
                                )
                            };
                            s.show_toast(msg, false, cx);
                        });
                    }
                    Err(err) => {
                        view.account_display_seen = prev;
                        if let Some(prev_val) = prev {
                            apply_shell_patch(
                                &store,
                                json!({ "account_display_seen": prev_val }),
                                None,
                                cx,
                            );
                        }
                        store.update(cx, |s, cx| {
                            s.show_toast(err, true, cx);
                        });
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Đóng lớp popup con trên cùng khi nhấn `Escape`; trả về `true` nếu đã tiêu thụ phím.
    pub fn handle_escape(&mut self, cx: &mut Context<Self>) -> bool {
        if self.primary_hex_open {
            let was_drag = self.picker_drag_sv || self.picker_drag_hue;
            self.picker_drag_sv = false;
            self.picker_drag_hue = false;
            self.primary_hex_open = false;
            if was_drag {
                let rgb = crate::ui::theme::hsv_to_rgb(self.picker_h, self.picker_s, self.picker_v);
                let norm = format!("#{rgb:06x}");
                apply_shell_patch(&self.store, json!({ "primary_color": norm }), None, cx);
            }
            cx.notify();
            return true;
        }
        if self.font_dropdown_open {
            self.font_dropdown_open = false;
            cx.notify();
            return true;
        }
        if self.sidebar_config_open {
            self.sidebar_config_open = false;
            cx.notify();
            return true;
        }
        if self.release_preview_open {
            self.release_preview_open = false;
            cx.notify();
            return true;
        }
        false
    }

    fn close(&mut self, cx: &mut Context<Self>) {
        sound::stop_preview();
        self.playing_file = None;
        self.editing_qr_idx = None;
        self.release_preview_open = false;
        self.font_dropdown_open = false;
        self.sidebar_config_open = false;
        self.primary_hex_open = false;
        let was_drag = self.picker_drag_sv || self.picker_drag_hue;
        self.picker_drag_sv = false;
        self.picker_drag_hue = false;
        if was_drag {
            let rgb = crate::ui::theme::hsv_to_rgb(self.picker_h, self.picker_s, self.picker_v);
            let norm = format!("#{rgb:06x}");
            apply_shell_patch(&self.store, json!({ "primary_color": norm }), None, cx);
        }
        self.store.update(cx, |s, cx| {
            s.settings_open = false;
            s.settings_target_tab = None;
            cx.notify();
        });
    }

    fn select_tab(&mut self, tab: SettingsTab, cx: &mut Context<Self>) {
        if tab != SettingsTab::Notifications && self.playing_file.is_some() {
            sound::stop_preview();
            self.playing_file = None;
        }
        if tab != SettingsTab::Zalo {
            self.editing_qr_idx = None;
        }
        self.font_dropdown_open = false;
        self.sidebar_config_open = false;
        self.primary_hex_open = false;
        self.tab = tab;
        if tab == SettingsTab::System {
            updater_actions::load_releases_history(self.store.clone(), false, cx);
        }
        if tab == SettingsTab::Zalo {
            self.load_account_display_seen(false, cx);
            crate::app::nuc_vault::refresh_status(self.store.clone(), cx);
        }
        if tab == SettingsTab::Line || tab == SettingsTab::Telegram {
            crate::app::nuc_vault::refresh_status(self.store.clone(), cx);
        }
        cx.notify();
    }

    fn open_release_preview(&mut self, cx: &mut Context<Self>) {
        self.release_preview_open = true;
        updater_actions::load_releases_history(self.store.clone(), false, cx);
        cx.notify();
    }

    fn toggle_sound_preview(&mut self, key: String, path: PathBuf, cx: &mut Context<Self>) {
        if self.playing_file.as_deref() == Some(key.as_str()) {
            sound::stop_preview();
            self.playing_file = None;
            cx.notify();
            return;
        }
        self.playing_seq = self.playing_seq.wrapping_add(1);
        let seq = self.playing_seq;
        self.playing_file = Some(key);
        sound::play_preview(&path);
        cx.notify();

        cx.spawn(async move |this, cx: &mut AsyncApp| {
            cx.background_executor().timer(Duration::from_secs(4)).await;
            let _ = this.update(cx, |view, cx| {
                if view.playing_seq == seq {
                    view.playing_file = None;
                    cx.notify();
                }
            });
        })
        .detach();
    }

    fn submit_hidden_pin(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let pin = self.pin_input.read(cx).value().trim().to_string();
        if pin.len() != 4 || !pin.chars().all(|c| c.is_ascii_digit()) {
            self.store.update(cx, |s, cx| {
                let lang = s.lang();
                s.show_toast(
                    t(
                        lang,
                        "Mã PIN phải gồm đúng 4 chữ số",
                        "PIN must be exactly 4 digits",
                    ),
                    true,
                    cx,
                );
            });
            return;
        }
        social_actions::reset_hidden_chat_pin_now(self.store.clone(), pin, cx);
        self.pin_input.update(cx, |inp, cx| {
            inp.set_value("", window, cx);
        });
    }

    #[allow(dead_code)]
    fn clear_hidden_pin(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        social_actions::reset_hidden_chat_pin_now(self.store.clone(), String::new(), cx);
        self.pin_input.update(cx, |inp, cx| {
            inp.set_value("", window, cx);
        });
    }

    fn add_quick_reply(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let text = self.qr_input.read(cx).value().trim().to_string();
        if text.is_empty() {
            return;
        }
        let mut next = self.store.read(cx).shell_settings.quick_replies.clone();
        if next.len() >= 5 {
            return;
        }
        next.push(text);
        apply_shell_patch(&self.store, json!({ "quick_replies": next }), Some(window), cx);
        self.qr_input.update(cx, |inp, cx| {
            inp.set_value("", window, cx);
        });
    }

    fn start_edit_quick_reply(
        &mut self,
        idx: usize,
        current: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.editing_qr_idx = Some(idx);
        self.qr_edit_input.update(cx, |inp, cx| {
            inp.set_value(current, window, cx);
        });
        cx.notify();
    }

    fn commit_edit_quick_reply(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(idx) = self.editing_qr_idx.take() else {
            return;
        };
        let cleaned = self.qr_edit_input.read(cx).value().trim().to_string();
        if cleaned.is_empty() {
            cx.notify();
            return;
        }
        let mut next = self.store.read(cx).shell_settings.quick_replies.clone();
        if idx < next.len() {
            next[idx] = cleaned;
            apply_shell_patch(&self.store, json!({ "quick_replies": next }), Some(window), cx);
        }
        cx.notify();
    }

    fn cancel_edit_quick_reply(&mut self, cx: &mut Context<Self>) {
        self.editing_qr_idx = None;
        cx.notify();
    }

    fn commit_primary_hex(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let raw = self.primary_hex_input.read(cx).value().trim().to_string();
        if let Some(rgb) = crate::ui::theme::parse_hex_rgb(&raw) {
            let (h, s, v) = crate::ui::theme::rgb_to_hsv(rgb);
            self.picker_h = h;
            self.picker_s = s;
            self.picker_v = v;
            let norm = format!("#{rgb:06x}");
            apply_shell_patch(
                &self.store,
                json!({ "primary_color": norm }),
                Some(window),
                cx,
            );
            self.primary_hex_open = false;
            cx.notify();
        } else {
            self.store.update(cx, |s, cx| {
                let lang = s.lang();
                s.show_toast(
                    t(
                        lang,
                        "Mã màu không hợp lệ (ví dụ: #0b7cff)",
                        "Invalid hex color (e.g. #0b7cff)",
                    ),
                    true,
                    cx,
                );
            });
        }
    }

    /// Cập nhật màu chủ đạo tức thì trong RAM khi kéo trên bảng màu vuông 2D (không ghi đĩa mỗi frame).
    fn apply_picker_hsv_live(&mut self, persist: bool, window: &mut Window, cx: &mut Context<Self>) {
        let rgb = crate::ui::theme::hsv_to_rgb(self.picker_h, self.picker_s, self.picker_v);
        let norm = format!("#{rgb:06x}");
        self.primary_hex_input
            .update(cx, |inp, cx| inp.set_value(norm.clone(), window, cx));
        if persist {
            apply_shell_patch(
                &self.store,
                json!({ "primary_color": norm }),
                Some(window),
                cx,
            );
        } else {
            crate::ui::theme::set_primary_color(&norm);
            let theme_now = self.store.update(cx, |s, cx| {
                s.shell_settings.primary_color = norm;
                cx.notify();
                s.shell_settings.theme.clone()
            });
            sync_gpui_component_theme(&theme_now, Some(window), cx);
        }
        cx.notify();
    }

    fn update_sv_from_pos(
        &mut self,
        pos: gpui::Point<Pixels>,
        persist: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let b = self.sv_bounds.get();
        let w = f32::from(b.size.width);
        let h = f32::from(b.size.height);
        if w <= 1.0 || h <= 1.0 {
            return;
        }
        let s = ((f32::from(pos.x) - f32::from(b.origin.x)) / w).clamp(0.0, 1.0);
        let v = (1.0 - (f32::from(pos.y) - f32::from(b.origin.y)) / h).clamp(0.0, 1.0);
        self.picker_s = s;
        self.picker_v = v;
        self.apply_picker_hsv_live(persist, window, cx);
    }

    fn update_hue_from_pos(
        &mut self,
        pos: gpui::Point<Pixels>,
        persist: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let b = self.hue_bounds.get();
        let w = f32::from(b.size.width);
        if w <= 1.0 {
            return;
        }
        let ratio = ((f32::from(pos.x) - f32::from(b.origin.x)) / w).clamp(0.0, 0.9999);
        self.picker_h = ratio * 360.0;
        self.apply_picker_hsv_live(persist, window, cx);
    }

    /// Popup cấu hình chi tiết cho tính năng ẩn thanh danh sách chat (giọt nước slime & bubble tin mới).
    fn render_sidebar_config_popup(
        &self,
        lang: Lang,
        cfg: &window_state::ShellSettings,
        modal_h: f32,
        pal: Palette,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let view_close_bg = cx.entity().clone();
        let view_close_hdr = cx.entity().clone();
        let view_close_done = cx.entity().clone();

        let cur_mode = cfg.sidebar_reveal_mode.as_str();
        let cur_w = cfg.sidebar_droplet_width.clamp(16, 42);
        let cur_h = cfg.sidebar_droplet_height.clamp(64, 156);
        let cur_full = cfg.sidebar_droplet_fullness.clamp(30, 92);
        let cur_drop_col = cfg.sidebar_droplet_color.as_str();
        let cur_ttl = cfg.sidebar_bubble_ttl_ms;

        let pill_bg = if pal.is_dark {
            hexa(0x080c14, 0.55)
        } else {
            pal.surface2
        };

        let st_m_click = self.store.clone();
        let st_m_hover = self.store.clone();
        let st_p_std = self.store.clone();
        let st_p_med = self.store.clone();
        let st_p_big = self.store.clone();
        let st_c_red = self.store.clone();
        let st_c_pri = self.store.clone();
        let st_t_3 = self.store.clone();
        let st_t_5 = self.store.clone();
        let st_t_8 = self.store.clone();
        let st_reset = self.store.clone();

        let is_preset_std = cur_w == 20 && cur_h == 84 && cur_full == 35;
        let is_preset_med = cur_w == 26 && cur_h == 96 && cur_full == 64;
        let is_preset_big = cur_w == 32 && cur_h == 116 && cur_full == 80;

        let stepper_row = |id_prefix: &'static str,
                           label: &'static str,
                           val_text: String,
                           ratio: f32,
                           can_dec: bool,
                           can_inc: bool,
                           on_dec: Box<dyn Fn(&mut Window, &mut App) + 'static>,
                           on_inc: Box<dyn Fn(&mut Window, &mut App) + 'static>|
         -> AnyElement {
            let pct = (ratio.clamp(0.0, 1.0) * 100.0).round();
            let id_dec = ElementId::Name(SharedString::from(format!("{id_prefix}-dec")));
            let id_inc = ElementId::Name(SharedString::from(format!("{id_prefix}-inc")));
            div()
                .w_full()
                .flex()
                .items_center()
                .gap(px(10.0))
                .child(
                    div()
                        .w(px(78.0))
                        .flex_shrink_0()
                        .text_size(px(12.0))
                        .text_color(pal.text2)
                        .child(label),
                )
                .child(
                    div()
                        .flex_1()
                        .h(px(6.0))
                        .rounded_full()
                        .bg(pal.surface3)
                        .overflow_hidden()
                        .child(
                            div()
                                .h_full()
                                .w(gpui::relative(pct / 100.0))
                                .rounded_full()
                                .bg(pal.accent),
                        ),
                )
                .child(
                    div()
                        .w(px(42.0))
                        .flex_shrink_0()
                        .text_right()
                        .text_size(px(11.5))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(pal.text)
                        .child(val_text),
                )
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(4.0))
                        .flex_shrink_0()
                        .child(
                            div()
                                .id(id_dec)
                                .size(px(24.0))
                                .rounded(px(6.0))
                                .bg(pal.surface2)
                                .border_1()
                                .border_color(pal.border)
                                .flex()
                                .items_center()
                                .justify_center()
                                .text_size(px(13.0))
                                .font_weight(FontWeight::BOLD)
                                .text_color(if can_dec { pal.text } else { pal.faint })
                                .when(can_dec, |el| {
                                    el.cursor_pointer()
                                        .hover(move |s| s.bg(pal.surface3))
                                        .on_click(move |_, window, cx| {
                                            cx.stop_propagation();
                                            on_dec(window, cx);
                                        })
                                })
                                .child("−"),
                        )
                        .child(
                            div()
                                .id(id_inc)
                                .size(px(24.0))
                                .rounded(px(6.0))
                                .bg(pal.surface2)
                                .border_1()
                                .border_color(pal.border)
                                .flex()
                                .items_center()
                                .justify_center()
                                .text_size(px(13.0))
                                .font_weight(FontWeight::BOLD)
                                .text_color(if can_inc { pal.text } else { pal.faint })
                                .when(can_inc, |el| {
                                    el.cursor_pointer()
                                        .hover(move |s| s.bg(pal.surface3))
                                        .on_click(move |_, window, cx| {
                                            cx.stop_propagation();
                                            on_inc(window, cx);
                                        })
                                })
                                .child("+"),
                        ),
                )
                .into_any_element()
        };

        let st_w_dec = self.store.clone();
        let st_w_inc = self.store.clone();
        let st_h_dec = self.store.clone();
        let st_h_inc = self.store.clone();
        let st_f_dec = self.store.clone();
        let st_f_inc = self.store.clone();

        let card = div()
            .id("sidebar-config-popup-card")
            .w(px(456.0))
            .max_w(px(480.0))
            .max_h(px((modal_h - 24.0).clamp(320.0, 660.0)))
            .rounded(px(15.0))
            .bg(pal.glass)
            .border_1()
            .border_color(pal.border_strong)
            .shadow_lg()
            .overflow_hidden()
            .occlude()
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .flex()
            .flex_col()
            .child(
                div()
                    .w_full()
                    .px(px(15.0))
                    .py(px(11.0))
                    .border_b_1()
                    .border_color(pal.border)
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(8.0))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(8.0))
                            .child(
                                div()
                                    .size(px(26.0))
                                    .rounded(px(7.5))
                                    .bg(pal.accent_soft)
                                    .border_1()
                                    .border_color(pal.accent_border)
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .child(icon(IconKind::Sliders, 14.0, pal.accent_fg)),
                            )
                            .child(
                                div()
                                    .text_size(px(14.0))
                                    .font_weight(FontWeight::BOLD)
                                    .text_color(pal.text)
                                    .child(t(
                                        lang,
                                        "Tuỳ chỉnh ẩn danh sách chat",
                                        "Sidebar collapse settings",
                                    )),
                            ),
                    )
                    .child(
                        div()
                            .id("scfg-close-x")
                            .size(px(26.0))
                            .rounded(px(7.0))
                            .flex()
                            .items_center()
                            .justify_center()
                            .cursor_pointer()
                            .hover(move |s| s.bg(pal.surface3))
                            .on_click(move |_, _, cx| {
                                cx.stop_propagation();
                                view_close_hdr.update(cx, |this, cx| {
                                    this.sidebar_config_open = false;
                                    cx.notify();
                                });
                            })
                            .child(icon(IconKind::Close, 14.0, pal.muted)),
                    ),
            )
            .child(
                div()
                    .id("scfg-body-scroll")
                    .w_full()
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .p(px(13.0))
                    .flex()
                    .flex_col()
                    .gap(px(9.5))
                    // 0. Xem trước 1:1 trực tiếp giọt nước & thẻ bubble mẫu
                    .child({
                        let view_prev = cx.entity().clone();
                        crate::ui::sidebar_edge::render_droplet_preview_stage(
                            cur_w,
                            cur_h,
                            cur_full,
                            cur_drop_col == "primary",
                            self.sidebar_preview_unread,
                            cfg.sidebar_bubble_timer_bar,
                            lang,
                            pal,
                            move |next_unread, _, cx| {
                                view_prev.update(cx, |this, cx| {
                                    this.sidebar_preview_unread = next_unread;
                                    cx.notify();
                                });
                            },
                        )
                    })
                    // 1. Chế độ mở lại sidebar
                    .child(
                        div()
                            .w_full()
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap(px(10.0))
                            .child(
                                div()
                                    .text_size(px(12.5))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(pal.text)
                                    .child(t(lang, "Kiểu mở lại", "Reveal trigger")),
                            )
                            .child(
                                div()
                                    .w(px(236.0))
                                    .p(px(3.0))
                                    .rounded(px(9.0))
                                    .bg(pill_bg)
                                    .border_1()
                                    .border_color(pal.border)
                                    .flex()
                                    .items_center()
                                    .gap(px(3.0))
                                    .child(seg_btn(
                                        "scfg-mode-click",
                                        None,
                                        t(lang, "Bấm giọt", "Click"),
                                        cur_mode != "hover",
                                        pal,
                                        move |window, cx| {
                                            apply_shell_patch(
                                                &st_m_click,
                                                json!({ "sidebar_reveal_mode": "click" }),
                                                Some(window),
                                                cx,
                                            );
                                        },
                                    ))
                                    .child(seg_btn(
                                        "scfg-mode-hover",
                                        None,
                                        t(lang, "Rê mép trái", "Left-edge hover"),
                                        cur_mode == "hover",
                                        pal,
                                        move |window, cx| {
                                            apply_shell_patch(
                                                &st_m_hover,
                                                json!({ "sidebar_reveal_mode": "hover" }),
                                                Some(window),
                                                cx,
                                            );
                                        },
                                    )),
                            ),
                    )
                    // 2. Kích thước & dáng giọt nước
                    .child(
                        div()
                            .w_full()
                            .p(px(11.0))
                            .rounded(px(11.0))
                            .bg(pal.surface)
                            .border_1()
                            .border_color(pal.border)
                            .flex()
                            .flex_col()
                            .gap(px(9.0))
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .justify_between()
                                    .gap(px(6.0))
                                    .child(
                                        div()
                                            .text_size(px(12.0))
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(pal.text)
                                            .child(t(lang, "Hình dáng giọt nước", "Droplet shape")),
                                    )
                                    .child(
                                        div()
                                            .flex()
                                            .items_center()
                                            .gap(px(4.0))
                                            .child(
                                                div()
                                                    .id("scfg-pre-std")
                                                    .px(px(7.0))
                                                    .py(px(3.0))
                                                    .rounded(px(6.0))
                                                    .bg(if is_preset_std {
                                                        pal.accent_soft
                                                    } else {
                                                        pal.surface2
                                                    })
                                                    .border_1()
                                                    .border_color(if is_preset_std {
                                                        pal.accent_border
                                                    } else {
                                                        pal.border
                                                    })
                                                    .text_size(px(11.0))
                                                    .font_weight(if is_preset_std {
                                                        FontWeight::SEMIBOLD
                                                    } else {
                                                        FontWeight::MEDIUM
                                                    })
                                                    .text_color(if is_preset_std {
                                                        pal.accent_fg
                                                    } else {
                                                        pal.text2
                                                    })
                                                    .cursor_pointer()
                                                    .on_click(move |_, window, cx| {
                                                        cx.stop_propagation();
                                                        apply_shell_patch(
                                                            &st_p_std,
                                                            json!({
                                                                "sidebar_droplet_width": 20,
                                                                "sidebar_droplet_height": 84,
                                                                "sidebar_droplet_fullness": 35
                                                            }),
                                                            Some(window),
                                                            cx,
                                                        );
                                                    })
                                                    .child(t(lang, "Chuẩn", "Default")),
                                            )
                                            .child(
                                                div()
                                                    .id("scfg-pre-med")
                                                    .px(px(7.0))
                                                    .py(px(3.0))
                                                    .rounded(px(6.0))
                                                    .bg(if is_preset_med {
                                                        pal.accent_soft
                                                    } else {
                                                        pal.surface2
                                                    })
                                                    .border_1()
                                                    .border_color(if is_preset_med {
                                                        pal.accent_border
                                                    } else {
                                                        pal.border
                                                    })
                                                    .text_size(px(11.0))
                                                    .font_weight(if is_preset_med {
                                                        FontWeight::SEMIBOLD
                                                    } else {
                                                        FontWeight::MEDIUM
                                                    })
                                                    .text_color(if is_preset_med {
                                                        pal.accent_fg
                                                    } else {
                                                        pal.text2
                                                    })
                                                    .cursor_pointer()
                                                    .on_click(move |_, window, cx| {
                                                        cx.stop_propagation();
                                                        apply_shell_patch(
                                                            &st_p_med,
                                                            json!({
                                                                "sidebar_droplet_width": 26,
                                                                "sidebar_droplet_height": 96,
                                                                "sidebar_droplet_fullness": 64
                                                            }),
                                                            Some(window),
                                                            cx,
                                                        );
                                                    })
                                                    .child(t(lang, "Vừa", "Medium")),
                                            )
                                            .child(
                                                div()
                                                    .id("scfg-pre-big")
                                                    .px(px(7.0))
                                                    .py(px(3.0))
                                                    .rounded(px(6.0))
                                                    .bg(if is_preset_big {
                                                        pal.accent_soft
                                                    } else {
                                                        pal.surface2
                                                    })
                                                    .border_1()
                                                    .border_color(if is_preset_big {
                                                        pal.accent_border
                                                    } else {
                                                        pal.border
                                                    })
                                                    .text_size(px(11.0))
                                                    .font_weight(if is_preset_big {
                                                        FontWeight::SEMIBOLD
                                                    } else {
                                                        FontWeight::MEDIUM
                                                    })
                                                    .text_color(if is_preset_big {
                                                        pal.accent_fg
                                                    } else {
                                                        pal.text2
                                                    })
                                                    .cursor_pointer()
                                                    .on_click(move |_, window, cx| {
                                                        cx.stop_propagation();
                                                        apply_shell_patch(
                                                            &st_p_big,
                                                            json!({
                                                                "sidebar_droplet_width": 32,
                                                                "sidebar_droplet_height": 116,
                                                                "sidebar_droplet_fullness": 80
                                                            }),
                                                            Some(window),
                                                            cx,
                                                        );
                                                    })
                                                    .child(t(lang, "Bầu lớn", "Plump")),
                                            ),
                                    ),
                            )
                            .child(stepper_row(
                                "scfg-w",
                                t(lang, "Độ rộng", "Width"),
                                format!("{cur_w}px"),
                                (cur_w as f32 - 16.0) / (42.0 - 16.0),
                                cur_w > 16,
                                cur_w < 42,
                                Box::new(move |window, cx| {
                                    apply_shell_patch(
                                        &st_w_dec,
                                        json!({ "sidebar_droplet_width": cur_w.saturating_sub(2).max(16) }),
                                        Some(window),
                                        cx,
                                    );
                                }),
                                Box::new(move |window, cx| {
                                    apply_shell_patch(
                                        &st_w_inc,
                                        json!({ "sidebar_droplet_width": (cur_w + 2).min(42) }),
                                        Some(window),
                                        cx,
                                    );
                                }),
                            ))
                            .child(stepper_row(
                                "scfg-h",
                                t(lang, "Độ cao", "Height"),
                                format!("{cur_h}px"),
                                (cur_h as f32 - 64.0) / (156.0 - 64.0),
                                cur_h > 64,
                                cur_h < 156,
                                Box::new(move |window, cx| {
                                    apply_shell_patch(
                                        &st_h_dec,
                                        json!({ "sidebar_droplet_height": cur_h.saturating_sub(4).max(64) }),
                                        Some(window),
                                        cx,
                                    );
                                }),
                                Box::new(move |window, cx| {
                                    apply_shell_patch(
                                        &st_h_inc,
                                        json!({ "sidebar_droplet_height": (cur_h + 4).min(156) }),
                                        Some(window),
                                        cx,
                                    );
                                }),
                            ))
                            .child(stepper_row(
                                "scfg-full",
                                t(lang, "Độ bầu", "Roundness"),
                                format!("{cur_full}%"),
                                (cur_full as f32 - 30.0) / (92.0 - 30.0),
                                cur_full > 30,
                                cur_full < 92,
                                Box::new(move |window, cx| {
                                    apply_shell_patch(
                                        &st_f_dec,
                                        json!({ "sidebar_droplet_fullness": cur_full.saturating_sub(5).max(30) }),
                                        Some(window),
                                        cx,
                                    );
                                }),
                                Box::new(move |window, cx| {
                                    apply_shell_patch(
                                        &st_f_inc,
                                        json!({ "sidebar_droplet_fullness": (cur_full + 5).min(92) }),
                                        Some(window),
                                        cx,
                                    );
                                }),
                            )),
                    )
                    // 3. Màu giọt khi có tin chưa đọc
                    .child(
                        div()
                            .w_full()
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap(px(10.0))
                            .child(
                                div()
                                    .text_size(px(12.5))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(pal.text)
                                    .child(t(lang, "Màu giọt chưa đọc", "Unread droplet")),
                            )
                            .child(
                                div()
                                    .w(px(236.0))
                                    .p(px(3.0))
                                    .rounded(px(9.0))
                                    .bg(pill_bg)
                                    .border_1()
                                    .border_color(pal.border)
                                    .flex()
                                    .items_center()
                                    .gap(px(3.0))
                                    .child(
                                        div()
                                            .id("scfg-col-red")
                                            .flex_1()
                                            .h(px(26.0))
                                            .rounded(px(6.5))
                                            .bg(if cur_drop_col != "primary" {
                                                hex(0xe11d48)
                                            } else {
                                                gpui::transparent_black()
                                            })
                                            .flex()
                                            .items_center()
                                            .justify_center()
                                            .text_size(px(11.5))
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(if cur_drop_col != "primary" {
                                                hex(0xffffff)
                                            } else {
                                                pal.muted
                                            })
                                            .cursor_pointer()
                                            .on_click(move |_, window, cx| {
                                                cx.stop_propagation();
                                                apply_shell_patch(
                                                    &st_c_red,
                                                    json!({ "sidebar_droplet_color": "red" }),
                                                    Some(window),
                                                    cx,
                                                );
                                            })
                                            .child(t(lang, "Đỏ nổi bật", "Vibrant Red")),
                                    )
                                    .child(
                                        div()
                                            .id("scfg-col-primary")
                                            .flex_1()
                                            .h(px(26.0))
                                            .rounded(px(6.5))
                                            .bg(if cur_drop_col == "primary" {
                                                pal.accent
                                            } else {
                                                gpui::transparent_black()
                                            })
                                            .flex()
                                            .items_center()
                                            .justify_center()
                                            .text_size(px(11.5))
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(if cur_drop_col == "primary" {
                                                pal.accent_ink
                                            } else {
                                                pal.muted
                                            })
                                            .cursor_pointer()
                                            .on_click(move |_, window, cx| {
                                                cx.stop_propagation();
                                                apply_shell_patch(
                                                    &st_c_pri,
                                                    json!({ "sidebar_droplet_color": "primary" }),
                                                    Some(window),
                                                    cx,
                                                );
                                            })
                                            .child(t(lang, "Theo Primary", "Primary")),
                                    ),
                            ),
                    )
                    // 4. Thời gian tự thu bubble tin mới
                    .child(
                        div()
                            .w_full()
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap(px(10.0))
                            .child(
                                div()
                                    .text_size(px(12.5))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(pal.text)
                                    .child(t(lang, "Tự thu bubble sau", "Bubble auto-hide")),
                            )
                            .child(
                                div()
                                    .w(px(236.0))
                                    .p(px(3.0))
                                    .rounded(px(9.0))
                                    .bg(pill_bg)
                                    .border_1()
                                    .border_color(pal.border)
                                    .flex()
                                    .items_center()
                                    .gap(px(3.0))
                                    .child(seg_btn(
                                        "scfg-ttl-3",
                                        None,
                                        "3.0s",
                                        cur_ttl <= 3500,
                                        pal,
                                        move |window, cx| {
                                            apply_shell_patch(
                                                &st_t_3,
                                                json!({ "sidebar_bubble_ttl_ms": 3000 }),
                                                Some(window),
                                                cx,
                                            );
                                        },
                                    ))
                                    .child(seg_btn(
                                        "scfg-ttl-5",
                                        None,
                                        "5.0s",
                                        cur_ttl > 3500 && cur_ttl <= 6500,
                                        pal,
                                        move |window, cx| {
                                            apply_shell_patch(
                                                &st_t_5,
                                                json!({ "sidebar_bubble_ttl_ms": 5000 }),
                                                Some(window),
                                                cx,
                                            );
                                        },
                                    ))
                                    .child(seg_btn(
                                        "scfg-ttl-8",
                                        None,
                                        "8.0s",
                                        cur_ttl > 6500,
                                        pal,
                                        move |window, cx| {
                                            apply_shell_patch(
                                                &st_t_8,
                                                json!({ "sidebar_bubble_ttl_ms": 8000 }),
                                                Some(window),
                                                cx,
                                            );
                                        },
                                    )),
                            ),
                    )
                    // 5. Thanh đếm ngược phía dưới bubble (mặc định tắt)
                    .child({
                        let st_bar = self.store.clone();
                        let bar_on = cfg.sidebar_bubble_timer_bar;
                        div()
                            .w_full()
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap(px(10.0))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .flex()
                                    .flex_col()
                                    .gap(px(1.5))
                                    .child(
                                        div()
                                            .text_size(px(12.5))
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(pal.text)
                                            .child(t(
                                                lang,
                                                "Thanh đếm ngược dưới bubble",
                                                "Bubble countdown bar",
                                            )),
                                    )
                                    .child(
                                        div()
                                            .text_size(px(11.0))
                                            .text_color(pal.muted)
                                            .child(t(
                                                lang,
                                                "Hiện vạch thời gian chạy cạn dưới mép thẻ thông báo",
                                                "Show remaining time bar along the bottom edge",
                                            )),
                                    ),
                            )
                            .child(studio_switch(
                                "scfg-timer-bar-sw",
                                bar_on,
                                false,
                                pal,
                                move |v, window, cx| {
                                    apply_shell_patch(
                                        &st_bar,
                                        json!({ "sidebar_bubble_timer_bar": v }),
                                        Some(window),
                                        cx,
                                    );
                                },
                            ))
                    })
                    .child(
                        div()
                            .text_size(px(11.0))
                            .text_color(pal.muted)
                            .child({
                                #[cfg(target_os = "macos")]
                                let shortcut = "Cmd+B";
                                #[cfg(not(target_os = "macos"))]
                                let shortcut = "Ctrl+B";
                                if lang.is_en() {
                                    format!(
                                        "Tip: Press {shortcut} to toggle; drag the droplet vertically along the left edge to reposition."
                                    )
                                } else {
                                    format!(
                                        "Mẹo: Dùng {shortcut} để ẩn/mở nhanh; giữ kéo giọt nước lên xuống dọc viền trái để đổi vị trí."
                                    )
                                }
                            }),
                    ),
            )
            .child(
                div()
                    .w_full()
                    .px(px(14.0))
                    .py(px(10.0))
                    .border_t_1()
                    .border_color(pal.border)
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(8.0))
                    .child(
                        div()
                            .id("scfg-reset-default")
                            .px(px(10.0))
                            .py(px(5.5))
                            .rounded(px(8.0))
                            .bg(pal.surface2)
                            .border_1()
                            .border_color(pal.border)
                            .text_size(px(12.0))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(pal.text2)
                            .cursor_pointer()
                            .hover(move |s| s.bg(pal.surface3))
                            .on_click(move |_, window, cx| {
                                cx.stop_propagation();
                                apply_shell_patch(
                                    &st_reset,
                                    json!({
                                        "sidebar_reveal_mode": "click",
                                        "sidebar_droplet_width": 20,
                                        "sidebar_droplet_height": 84,
                                        "sidebar_droplet_fullness": 35,
                                        "sidebar_droplet_color": "red",
                                        "sidebar_bubble_ttl_ms": 3000,
                                        "sidebar_bubble_timer_bar": false,
                                        "sidebar_droplet_y_ratio": 0.46
                                    }),
                                    Some(window),
                                    cx,
                                );
                            })
                            .child(t(lang, "Mặc định", "Reset")),
                    )
                    .child(
                        div()
                            .id("scfg-done-btn")
                            .px(px(16.0))
                            .py(px(6.0))
                            .rounded(px(8.0))
                            .bg(pal.accent)
                            .text_size(px(12.0))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(pal.accent_ink)
                            .cursor_pointer()
                            .hover(move |s| s.bg(pal.accent2))
                            .on_click(move |_, _, cx| {
                                cx.stop_propagation();
                                view_close_done.update(cx, |this, cx| {
                                    this.sidebar_config_open = false;
                                    cx.notify();
                                });
                            })
                            .child(t(lang, "Xong", "Done")),
                    ),
            );

        div()
            .id("sidebar-config-overlay")
            .absolute()
            .top_0()
            .left_0()
            .right_0()
            .bottom_0()
            .bg(pal.overlay)
            .flex()
            .items_center()
            .justify_center()
            .occlude()
            .on_mouse_down(MouseButton::Left, move |_, _, cx| {
                cx.stop_propagation();
                view_close_bg.update(cx, |this, cx| {
                    this.sidebar_config_open = false;
                    cx.notify();
                });
            })
            .child(card)
            .into_any_element()
    }

    // -----------------------------------------------------------------------
    // Tab 1: Chung (General)
    // -----------------------------------------------------------------------

    fn render_general_tab(
        &self,
        lang: Lang,
        cfg: &window_state::ShellSettings,
        pal: Palette,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let cur_lang = lang.code();
        let cur_theme = cfg.theme.clone();
        let cur_font = cfg.font_size.clone();
        let cur_font_fam = cfg.font_family.clone();

        let st_th_dark = self.store.clone();
        let st_th_light = self.store.clone();
        let st_th_sys = self.store.clone();
        let st_lang_vi = self.store.clone();
        let st_lang_en = self.store.clone();
        let st_ff_sys = self.store.clone();
        let st_ff_inter = self.store.clone();
        let st_ff_bvp = self.store.clone();
        let st_fn_sm = self.store.clone();
        let st_fn_md = self.store.clone();
        let st_fn_lg = self.store.clone();
        let st_enter = self.store.clone();

        let appearance_group = div()
            .w_full()
            .rounded(px(12.0))
            .bg(pal.surface)
            .border_1()
            .border_color(pal.border)
            .flex()
            .flex_col()
            // 1. Ngôn ngữ giao diện (Tiếng Việt / English)
            .child(grouped_seg_row(
                IconKind::Globe,
                t(lang, "Ngôn ngữ", "Language"),
                false,
                pal,
                vec![
                    seg_btn(
                        "set-lang-vi",
                        None,
                        "Tiếng Việt",
                        cur_lang == "vi",
                        pal,
                        move |window, cx| {
                            apply_shell_patch(
                                &st_lang_vi,
                                json!({ "lang": "vi" }),
                                Some(window),
                                cx,
                            );
                        },
                    ),
                    seg_btn(
                        "set-lang-en",
                        None,
                        "English",
                        cur_lang == "en",
                        pal,
                        move |window, cx| {
                            apply_shell_patch(
                                &st_lang_en,
                                json!({ "lang": "en" }),
                                Some(window),
                                cx,
                            );
                        },
                    ),
                ],
            ))
            // 2. Giao diện (Tối / Sáng / Hệ thống) kèm icon Moon / Sun / Monitor
            .child(grouped_seg_row(
                if cur_theme == "light" {
                    IconKind::Sun
                } else if cur_theme == "system" {
                    IconKind::Monitor
                } else {
                    IconKind::Moon
                },
                t(lang, "Giao diện", "Theme"),
                true,
                pal,
                vec![
                    seg_btn(
                        "set-theme-dark",
                        Some(IconKind::Moon),
                        t(lang, "Tối", "Dark"),
                        cur_theme == "dark",
                        pal,
                        move |window, cx| {
                            apply_shell_patch(
                                &st_th_dark,
                                json!({ "theme": "dark" }),
                                Some(window),
                                cx,
                            );
                        },
                    ),
                    seg_btn(
                        "set-theme-light",
                        Some(IconKind::Sun),
                        t(lang, "Sáng", "Light"),
                        cur_theme == "light",
                        pal,
                        move |window, cx| {
                            apply_shell_patch(
                                &st_th_light,
                                json!({ "theme": "light" }),
                                Some(window),
                                cx,
                            );
                        },
                    ),
                    seg_btn(
                        "set-theme-system",
                        Some(IconKind::Monitor),
                        t(lang, "Hệ thống", "System"),
                        cur_theme == "system",
                        pal,
                        move |window, cx| {
                            apply_shell_patch(
                                &st_th_sys,
                                json!({ "theme": "system" }),
                                Some(window),
                                cx,
                            );
                        },
                    ),
                ],
            ))
            // 3. Phông chữ giao diện dạng Dropdown popup nổi gọn gàng (cùng bề rộng với nút chọn, không đẩy bố cục)
            .child({
                let font_choices: [(&'static str, &'static str); 3] = [
                    (
                        "system",
                        #[cfg(target_os = "windows")]
                        if lang.is_en() { "System (Segoe UI)" } else { "Hệ thống (Segoe UI)" },
                        #[cfg(target_os = "macos")]
                        if lang.is_en() { "System (SF Pro)" } else { "Hệ thống (SF Pro)" },
                        #[cfg(not(any(target_os = "windows", target_os = "macos")))]
                        if lang.is_en() { "System" } else { "Hệ thống" },
                    ),
                    ("inter", "Inter"),
                    ("be_vietnam_pro", "Be Vietnam Pro"),
                ];
                let active_key = if cur_font_fam.is_empty() {
                    "system"
                } else {
                    cur_font_fam.as_str()
                };
                let active_label = font_choices
                    .iter()
                    .find(|(k, _)| *k == active_key)
                    .map(|(_, l)| *l)
                    .unwrap_or(t(lang, "Hệ thống", "System"));
                let dd_open = self.font_dropdown_open;
                let view_toggle = cx.entity().clone();
                let view_out = cx.entity().clone();
                let dd_w = px(200.0);

                let mut dd_wrap = div()
                    .relative()
                    .w(dd_w)
                    .flex_shrink_0()
                    .child(
                        div()
                            .id("set-font-dd-btn")
                            .w(dd_w)
                            .h(px(30.0))
                            .px(px(10.0))
                            .rounded(px(8.0))
                            .bg(if pal.is_dark {
                                hexa(0x080c14, 0.55)
                            } else {
                                pal.surface2
                            })
                            .border_1()
                            .border_color(if dd_open { pal.accent } else { pal.border })
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap(px(8.0))
                            .cursor_pointer()
                            .hover(move |s| s.border_color(pal.accent))
                            .on_mouse_down(gpui::MouseButton::Left, |_, _, cx| {
                                cx.stop_propagation();
                            })
                            .on_click(move |_, _, cx| {
                                cx.stop_propagation();
                                view_toggle.update(cx, |this, cx| {
                                    let just_closed = this
                                        .font_closed_at
                                        .is_some_and(|t0| t0.elapsed() < Duration::from_millis(180));
                                    this.font_closed_at = None;
                                    if just_closed && !this.font_dropdown_open {
                                        return;
                                    }
                                    this.font_dropdown_open = !this.font_dropdown_open;
                                    cx.notify();
                                });
                            })
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .text_size(px(12.5))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(pal.text)
                                    .truncate()
                                    .child(active_label),
                            )
                            .child(icon(
                                if dd_open {
                                    IconKind::ChevronUp
                                } else {
                                    IconKind::ChevronDown
                                },
                                14.0,
                                pal.muted,
                            )),
                    );

                if dd_open {
                    let st_choices = [st_ff_sys, st_ff_inter, st_ff_bvp];
                    let mut popup = div()
                        .id("set-font-dd-popup")
                        .occlude()
                        .absolute()
                        .top(px(34.0))
                        .right_0()
                        .w(dd_w)
                        .p(px(4.0))
                        .rounded(px(10.0))
                        .bg(pal.surface)
                        .border_1()
                        .border_color(pal.border_strong)
                        .shadow_lg()
                        .flex()
                        .flex_col()
                        .gap(px(2.0))
                        .on_mouse_down(gpui::MouseButton::Left, |_, _, cx| {
                            cx.stop_propagation();
                        })
                        .on_mouse_down_out(move |_, _, cx| {
                            view_out.update(cx, |this, cx| {
                                if this.font_dropdown_open {
                                    this.font_dropdown_open = false;
                                    this.font_closed_at = Some(std::time::Instant::now());
                                    cx.notify();
                                }
                            });
                        });
                    for ((fkey, flabel), st_pick) in
                        font_choices.into_iter().zip(st_choices.into_iter())
                    {
                        let is_sel = active_key == fkey;
                        let view_close = cx.entity().clone();
                        popup = popup.child(
                            div()
                                .id(SharedString::from(format!("set-ff-opt-{fkey}")))
                                .w_full()
                                .px(px(9.0))
                                .py(px(6.5))
                                .rounded(px(7.0))
                                .bg(if is_sel {
                                    pal.accent_soft
                                } else {
                                    gpui::transparent_black()
                                })
                                .flex()
                                .items_center()
                                .justify_between()
                                .gap(px(6.0))
                                .cursor_pointer()
                                .hover(move |s| s.bg(pal.surface2))
                                .on_click(move |_, window, cx| {
                                    cx.stop_propagation();
                                    apply_shell_patch(
                                        &st_pick,
                                        json!({ "font_family": fkey }),
                                        Some(window),
                                        cx,
                                    );
                                    view_close.update(cx, |this, cx| {
                                        this.font_dropdown_open = false;
                                        cx.notify();
                                    });
                                })
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w_0()
                                        .text_size(px(12.5))
                                        .font_weight(if is_sel {
                                            FontWeight::SEMIBOLD
                                        } else {
                                            FontWeight::MEDIUM
                                        })
                                        .text_color(if is_sel {
                                            pal.accent_fg
                                        } else {
                                            pal.text
                                        })
                                        .truncate()
                                        .child(flabel),
                                )
                                .when(is_sel, |d| {
                                    d.child(icon(IconKind::Check, 13.5, pal.accent_fg))
                                }),
                        );
                    }
                    dd_wrap = dd_wrap.child(gpui::deferred(popup).with_priority(72));
                }

                div()
                    .w_full()
                    .border_t_1()
                    .border_color(pal.line_soft)
                    .px(px(12.0))
                    .py(px(5.5))
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(10.0))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(9.0))
                            .min_w_0()
                            .child(
                                div()
                                    .size(px(26.0))
                                    .rounded(px(7.5))
                                    .bg(pal.accent_soft)
                                    .border_1()
                                    .border_color(pal.accent_border)
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .flex_shrink_0()
                                    .child(icon(IconKind::Sparkles, 14.0, pal.accent_fg)),
                            )
                            .child(
                                div()
                                    .text_size(px(12.5))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(pal.text)
                                    .child(t(lang, "Phông chữ", "Font")),
                            ),
                    )
                    .child(dd_wrap)
            })
            // 4. Cỡ chữ tin nhắn (Nhỏ / Vừa / Lớn)
            .child(grouped_seg_row(
                IconKind::Sliders,
                t(lang, "Cỡ chữ tin nhắn", "Font size"),
                true,
                pal,
                vec![
                    seg_btn(
                        "set-font-sm",
                        None,
                        t(lang, "Nhỏ", "Small"),
                        cur_font == "sm" || cur_font == "small",
                        pal,
                        move |window, cx| {
                            apply_shell_patch(
                                &st_fn_sm,
                                json!({ "font_size": "sm" }),
                                Some(window),
                                cx,
                            );
                        },
                    ),
                    seg_btn(
                        "set-font-md",
                        None,
                        t(lang, "Vừa", "Medium"),
                        cur_font == "md" || cur_font == "medium" || cur_font.is_empty(),
                        pal,
                        move |window, cx| {
                            apply_shell_patch(
                                &st_fn_md,
                                json!({ "font_size": "md" }),
                                Some(window),
                                cx,
                            );
                        },
                    ),
                    seg_btn(
                        "set-font-lg",
                        None,
                        t(lang, "Lớn", "Large"),
                        cur_font == "lg" || cur_font == "large",
                        pal,
                        move |window, cx| {
                            apply_shell_patch(
                                &st_fn_lg,
                                json!({ "font_size": "lg" }),
                                Some(window),
                                cx,
                            );
                        },
                    ),
                ],
            ))
            // 5. Màu chủ đạo (Primary) kèm chọn mã màu tuỳ chỉnh
            .child({
                let cur_pri_rgb = crate::ui::theme::parse_hex_rgb(&cfg.primary_color)
                    .unwrap_or(0x0b7cff);
                let cur_pri_hex = format!("#{cur_pri_rgb:06x}");
                let mut swatches = div()
                    .flex()
                    .items_center()
                    .gap(px(6.0))
                    .flex_shrink_0();
                for (hex_str, vi_name, en_name) in crate::ui::theme::PRIMARY_PRESETS {
                    let sw_rgb = crate::ui::theme::parse_hex_rgb(hex_str).unwrap_or(0x0b7cff);
                    let is_sel = sw_rgb == cur_pri_rgb;
                    let ink = crate::ui::theme::contrast_ink_for_rgb(sw_rgb);
                    let st_sw = self.store.clone();
                    let tip = if lang.is_en() { *en_name } else { *vi_name };
                    swatches = swatches.child(
                        div()
                            .id(SharedString::from(format!("set-pri-{sw_rgb:06x}")))
                            .size(px(20.0))
                            .rounded_full()
                            .bg(hex(sw_rgb))
                            .border_2()
                            .border_color(if is_sel {
                                pal.text
                            } else {
                                hexa(0xffffff, if pal.is_dark { 0.14 } else { 0.0 })
                            })
                            .flex()
                            .items_center()
                            .justify_center()
                            .cursor_pointer()
                            .tooltip(move |window, cx| Tooltip::new(tip).build(window, cx))
                            .on_click(move |_, window, cx| {
                                cx.stop_propagation();
                                apply_shell_patch(
                                    &st_sw,
                                    json!({ "primary_color": *hex_str }),
                                    Some(window),
                                    cx,
                                );
                            })
                            .when(is_sel, |d| d.child(icon(IconKind::Check, 11.0, ink))),
                    );
                }

                let hex_open = self.primary_hex_open;
                let view_hex_btn = cx.entity().clone();
                let view_hex_out = cx.entity().clone();
                let view_hex_ok = cx.entity().clone();
                let cur_hex_init = cur_pri_hex.clone();
                let mut hex_wrap = div().relative().flex_shrink_0().child(
                    div()
                        .id("set-pri-hex-trigger")
                        .h(px(26.0))
                        .px(px(7.0))
                        .rounded(px(7.0))
                        .bg(if hex_open { pal.surface3 } else { pal.surface2 })
                        .border_1()
                        .border_color(if hex_open { pal.accent } else { pal.border })
                        .flex()
                        .items_center()
                        .gap(px(5.0))
                        .cursor_pointer()
                        .hover(move |s| s.bg(pal.surface3))
                        .tooltip(move |window, cx| {
                            Tooltip::new(t(lang, "Chọn màu tuỳ chỉnh", "Pick custom color"))
                                .build(window, cx)
                        })
                        .on_click(move |_, window, cx| {
                            cx.stop_propagation();
                            let h_str = cur_hex_init.clone();
                            view_hex_btn.update(cx, |this, cx| {
                                let just_closed = this
                                    .hex_closed_at
                                    .is_some_and(|t0| t0.elapsed() < Duration::from_millis(180));
                                this.hex_closed_at = None;
                                if just_closed && !this.primary_hex_open {
                                    return;
                                }
                                this.primary_hex_open = !this.primary_hex_open;
                                this.picker_drag_sv = false;
                                this.picker_drag_hue = false;
                                if this.primary_hex_open {
                                    let (hh, ss, vv) = crate::ui::theme::rgb_to_hsv(cur_pri_rgb);
                                    this.picker_h = hh;
                                    this.picker_s = ss;
                                    this.picker_v = vv;
                                    this.primary_hex_input
                                        .update(cx, |inp, cx| inp.set_value(h_str, window, cx));
                                }
                                cx.notify();
                            });
                        })
                        .child(
                            div()
                                .size(px(11.0))
                                .rounded(px(3.0))
                                .bg(hex(cur_pri_rgb))
                                .border_1()
                                .border_color(pal.border_strong),
                        )
                        .child(
                            div()
                                .text_size(px(11.0))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(pal.text2)
                                .child(cur_pri_hex),
                        ),
                );
                if hex_open {
                    let sq_w = 216.0f32;
                    let sq_h = 144.0f32;
                    let hue_h = 14.0f32;
                    let pure_hue_rgb = crate::ui::theme::hsv_to_rgb(self.picker_h, 1.0, 1.0);
                    let picked_rgb =
                        crate::ui::theme::hsv_to_rgb(self.picker_h, self.picker_s, self.picker_v);
                    let picked_ink = crate::ui::theme::contrast_ink_for_rgb(picked_rgb);
                    let ret_x = (self.picker_s * sq_w - 6.5).clamp(-4.0, sq_w - 9.0);
                    let ret_y = ((1.0 - self.picker_v) * sq_h - 6.5).clamp(-4.0, sq_h - 9.0);
                    let hue_x = ((self.picker_h / 360.0) * sq_w - 7.0).clamp(0.0, sq_w - 14.0);

                    let sv_bounds_cap = self.sv_bounds.clone();
                    let hue_bounds_cap = self.hue_bounds.clone();
                    let view_sv_down = cx.entity().clone();
                    let view_hue_down = cx.entity().clone();
                    let view_pop_move = cx.entity().clone();
                    let view_pop_up = cx.entity().clone();
                    let view_pop_up_out = cx.entity().clone();

                    let sv_square = div()
                        .id("set-pri-sv-square")
                        .relative()
                        .w(px(sq_w))
                        .h(px(sq_h))
                        .rounded(px(8.0))
                        .overflow_hidden()
                        .border_1()
                        .border_color(pal.border_strong)
                        .cursor(gpui::CursorStyle::Crosshair)
                        .bg(linear_gradient(
                            90.0,
                            linear_color_stop(hex(0xffffff), 0.0),
                            linear_color_stop(hex(pure_hue_rgb), 1.0),
                        ))
                        .on_mouse_down(MouseButton::Left, move |ev, window, cx| {
                            cx.stop_propagation();
                            let pos = ev.position;
                            view_sv_down.update(cx, |this, cx| {
                                this.picker_drag_sv = true;
                                this.picker_drag_hue = false;
                                this.update_sv_from_pos(pos, false, window, cx);
                            });
                        })
                        // Phủ đen dọc từ trong suốt -> đen tạo không gian HSV 2D chuẩn
                        .child(
                            div()
                                .absolute()
                                .top_0()
                                .left_0()
                                .right_0()
                                .bottom_0()
                                .bg(linear_gradient(
                                    180.0,
                                    linear_color_stop(hexa(0x000000, 0.0), 0.0),
                                    linear_color_stop(hex(0x000000), 1.0),
                                )),
                        )
                        // Ghi nhận chính xác toạ độ khung 2D để chọn/kéo đúng pixel
                        .child(
                            canvas(
                                move |bounds, _, _| {
                                    sv_bounds_cap.set(bounds);
                                },
                                |_, _, _, _| {},
                            )
                            .absolute()
                            .top_0()
                            .left_0()
                            .w(px(sq_w))
                            .h(px(sq_h)),
                        )
                        // Tâm tròn chỉ màu đang chọn
                        .child(
                            div()
                                .absolute()
                                .left(px(ret_x))
                                .top(px(ret_y))
                                .size(px(13.0))
                                .rounded_full()
                                .bg(hex(picked_rgb))
                                .border_2()
                                .border_color(hex(0xffffff))
                                .shadow_md(),
                        );

                    let hue_seg = |a: u32, b: u32| {
                        div().flex_1().h_full().bg(linear_gradient(
                            90.0,
                            linear_color_stop(hex(a), 0.0),
                            linear_color_stop(hex(b), 1.0),
                        ))
                    };
                    let hue_bar = div()
                        .id("set-pri-hue-bar")
                        .relative()
                        .w(px(sq_w))
                        .h(px(hue_h))
                        .rounded_full()
                        .overflow_hidden()
                        .border_1()
                        .border_color(pal.border_strong)
                        .cursor_pointer()
                        .flex()
                        .flex_row()
                        .on_mouse_down(MouseButton::Left, move |ev, window, cx| {
                            cx.stop_propagation();
                            let pos = ev.position;
                            view_hue_down.update(cx, |this, cx| {
                                this.picker_drag_hue = true;
                                this.picker_drag_sv = false;
                                this.update_hue_from_pos(pos, false, window, cx);
                            });
                        })
                        .child(hue_seg(0xff0000, 0xffff00))
                        .child(hue_seg(0xffff00, 0x00ff00))
                        .child(hue_seg(0x00ff00, 0x00ffff))
                        .child(hue_seg(0x00ffff, 0x0000ff))
                        .child(hue_seg(0x0000ff, 0xff00ff))
                        .child(hue_seg(0xff00ff, 0xff0000))
                        .child(
                            canvas(
                                move |bounds, _, _| {
                                    hue_bounds_cap.set(bounds);
                                },
                                |_, _, _, _| {},
                            )
                            .absolute()
                            .top_0()
                            .left_0()
                            .w(px(sq_w))
                            .h(px(hue_h)),
                        )
                        .child(
                            div()
                                .absolute()
                                .left(px(hue_x))
                                .top(px(-0.5))
                                .size(px(14.0))
                                .rounded_full()
                                .bg(hex(pure_hue_rgb))
                                .border_2()
                                .border_color(hex(0xffffff))
                                .shadow_sm(),
                        );

                    let pop = div()
                        .id("set-pri-hex-popover")
                        .absolute()
                        .top(px(30.0))
                        .right(px(0.0))
                        .w(px(236.0))
                        .p(px(10.0))
                        .rounded(px(12.0))
                        .bg(pal.glass)
                        .border_1()
                        .border_color(pal.border_strong)
                        .shadow_lg()
                        .occlude()
                        .flex()
                        .flex_col()
                        .gap(px(9.0))
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .on_mouse_move(move |ev: &gpui::MouseMoveEvent, window, cx| {
                            let pos = ev.position;
                            view_pop_move.update(cx, |this, cx| {
                                if this.picker_drag_sv {
                                    this.update_sv_from_pos(pos, false, window, cx);
                                } else if this.picker_drag_hue {
                                    this.update_hue_from_pos(pos, false, window, cx);
                                }
                            });
                        })
                        .on_mouse_up(MouseButton::Left, move |_, window, cx| {
                            view_pop_up.update(cx, |this, cx| {
                                if this.picker_drag_sv || this.picker_drag_hue {
                                    this.picker_drag_sv = false;
                                    this.picker_drag_hue = false;
                                    this.apply_picker_hsv_live(true, window, cx);
                                }
                            });
                        })
                        .on_mouse_up_out(MouseButton::Left, move |_, window, cx| {
                            view_pop_up_out.update(cx, |this, cx| {
                                if this.picker_drag_sv || this.picker_drag_hue {
                                    this.picker_drag_sv = false;
                                    this.picker_drag_hue = false;
                                    this.apply_picker_hsv_live(true, window, cx);
                                }
                            });
                        })
                        .on_mouse_down_out(move |_, window, cx| {
                            view_hex_out.update(cx, |this, cx| {
                                if this.primary_hex_open {
                                    let was_drag = this.picker_drag_sv || this.picker_drag_hue;
                                    this.picker_drag_sv = false;
                                    this.picker_drag_hue = false;
                                    if was_drag {
                                        this.apply_picker_hsv_live(true, window, cx);
                                    }
                                    this.primary_hex_open = false;
                                    this.hex_closed_at = Some(std::time::Instant::now());
                                    cx.notify();
                                }
                            });
                        })
                        .child(sv_square)
                        .child(hue_bar)
                        .child(
                            div()
                                .w_full()
                                .flex()
                                .items_center()
                                .gap(px(6.0))
                                .child(
                                    div()
                                        .w(px(28.0))
                                        .h(px(26.0))
                                        .rounded(px(6.5))
                                        .bg(hex(picked_rgb))
                                        .border_1()
                                        .border_color(pal.border_strong)
                                        .flex_shrink_0()
                                        .flex()
                                        .items_center()
                                        .justify_center()
                                        .text_size(px(11.0))
                                        .font_weight(FontWeight::BOLD)
                                        .text_color(picked_ink)
                                        .child("Aa"),
                                )
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w_0()
                                        .child(Input::new(&self.primary_hex_input).small()),
                                )
                                .child(
                                    div()
                                        .id("set-pri-hex-apply")
                                        .px(px(9.0))
                                        .h(px(26.0))
                                        .rounded(px(6.5))
                                        .bg(pal.accent)
                                        .flex()
                                        .items_center()
                                        .justify_center()
                                        .text_size(px(11.5))
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(pal.accent_ink)
                                        .cursor_pointer()
                                        .on_click(move |_, window, cx| {
                                            cx.stop_propagation();
                                            view_hex_ok.update(cx, |this, cx| {
                                                this.commit_primary_hex(window, cx);
                                            });
                                        })
                                        .child(t(lang, "Xong", "Done")),
                                ),
                        );
                    hex_wrap = hex_wrap.child(gpui::deferred(pop).with_priority(74));
                }

                div()
                    .w_full()
                    .border_t_1()
                    .border_color(pal.line_soft)
                    .px(px(12.0))
                    .py(px(5.5))
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(10.0))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(9.0))
                            .min_w_0()
                            .child(
                                div()
                                    .size(px(26.0))
                                    .rounded(px(7.5))
                                    .bg(pal.accent_soft)
                                    .border_1()
                                    .border_color(pal.accent_border)
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .flex_shrink_0()
                                    .child(icon(IconKind::Star, 14.0, pal.accent_fg)),
                            )
                            .child(
                                div()
                                    .text_size(px(12.5))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(pal.text)
                                    .child(t(lang, "Màu chủ đạo", "Primary color")),
                            ),
                    )
                    .child(
                        div()
                            .w(px(282.0))
                            .flex_shrink_0()
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap(px(6.0))
                            .child(swatches)
                            .child(hex_wrap),
                    )
            })
            // 6. Ẩn danh sách chat: 2 chế độ trên 1 dòng + nút Chi tiết mở popup cấu hình riêng
            .child({
                let cur_mode = cfg.sidebar_reveal_mode.as_str();
                let st_sb_click = self.store.clone();
                let st_sb_hover = self.store.clone();
                let view_open_cfg = cx.entity().clone();
                let pill_bg = if pal.is_dark {
                    hexa(0x080c14, 0.55)
                } else {
                    pal.surface2
                };
                div()
                    .w_full()
                    .border_t_1()
                    .border_color(pal.line_soft)
                    .px(px(12.0))
                    .py(px(5.5))
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(10.0))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(9.0))
                            .min_w_0()
                            .child(
                                div()
                                    .size(px(26.0))
                                    .rounded(px(7.5))
                                    .bg(pal.accent_soft)
                                    .border_1()
                                    .border_color(pal.accent_border)
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .flex_shrink_0()
                                    .child(icon(IconKind::ChevronLeft, 14.0, pal.accent_fg)),
                            )
                            .child(
                                div()
                                    .text_size(px(12.5))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(pal.text)
                                    .child(t(lang, "Ẩn danh sách chat", "Sidebar collapse")),
                            ),
                    )
                    .child(
                        div()
                            .w(px(282.0))
                            .flex_shrink_0()
                            .flex()
                            .items_center()
                            .gap(px(6.0))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .p(px(3.0))
                                    .rounded(px(9.0))
                                    .bg(pill_bg)
                                    .border_1()
                                    .border_color(pal.border)
                                    .flex()
                                    .items_center()
                                    .gap(px(3.0))
                                    .child(seg_btn(
                                        "set-sb-click",
                                        None,
                                        t(lang, "Bấm", "Click"),
                                        cur_mode != "hover",
                                        pal,
                                        move |window, cx| {
                                            apply_shell_patch(
                                                &st_sb_click,
                                                json!({ "sidebar_reveal_mode": "click" }),
                                                Some(window),
                                                cx,
                                            );
                                        },
                                    ))
                                    .child(seg_btn(
                                        "set-sb-hover",
                                        None,
                                        t(lang, "Rê mép", "Hover"),
                                        cur_mode == "hover",
                                        pal,
                                        move |window, cx| {
                                            apply_shell_patch(
                                                &st_sb_hover,
                                                json!({ "sidebar_reveal_mode": "hover" }),
                                                Some(window),
                                                cx,
                                            );
                                        },
                                    )),
                            )
                            .child(
                                div()
                                    .id("set-sb-detail-btn")
                                    .h(px(32.0))
                                    .px(px(9.0))
                                    .rounded(px(8.5))
                                    .bg(pal.surface2)
                                    .border_1()
                                    .border_color(pal.border)
                                    .flex()
                                    .items_center()
                                    .gap(px(5.0))
                                    .flex_shrink_0()
                                    .text_size(px(11.5))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(pal.text2)
                                    .cursor_pointer()
                                    .hover(move |s| s.bg(pal.surface3).text_color(pal.text))
                                    .tooltip(move |window, cx| {
                                        Tooltip::new(t(
                                            lang,
                                            "Tuỳ chỉnh giọt nước & bubble thông báo",
                                            "Configure droplet & floating bubbles",
                                        ))
                                        .build(window, cx)
                                    })
                                    .on_click(move |_, _, cx| {
                                        cx.stop_propagation();
                                        view_open_cfg.update(cx, |this, cx| {
                                            this.sidebar_config_open = true;
                                            cx.notify();
                                        });
                                    })
                                    .child(icon(IconKind::Settings, 13.0, pal.accent_fg))
                                    .child(t(lang, "Chi tiết", "Details")),
                            ),
                    )
            });

        let composing_group = div()
            .w_full()
            .rounded(px(12.0))
            .bg(pal.surface)
            .border_1()
            .border_color(pal.border)
            .overflow_hidden()
            .flex()
            .flex_col()
            .child(grouped_toggle_row(
                "set-send-enter",
                IconKind::Send,
                t(lang, "Nhấn Enter để gửi tin nhắn", "Press Enter to send"),
                if cfg.send_on_enter {
                    t(
                        lang,
                        "Enter gửi · Shift+Enter xuống dòng (áp dụng chung cho các nền tảng)",
                        "Enter sends · Shift+Enter new line (applies across platforms)",
                    )
                } else {
                    t(
                        lang,
                        "Ctrl+Enter gửi · Enter xuống dòng (áp dụng chung cho các nền tảng)",
                        "Ctrl+Enter sends · Enter new line (applies across platforms)",
                    )
                },
                cfg.send_on_enter,
                false,
                false,
                pal,
                move |v, window, cx| {
                    apply_shell_patch(&st_enter, json!({ "send_on_enter": v }), Some(window), cx);
                },
            ));

        let (cache_items, cache_bytes) = crate::app::media_cache::cache_memory_stats();
        let cache_mb = cache_bytes as f64 / (1024.0 * 1024.0);
        let mem_desc = match crate::app::media_cache::current_process_memory_mb() {
            Some((ws_mb, priv_mb)) => format!(
                "Working Set: {ws_mb:.0} MB · Private RAM: {priv_mb:.0} MB · Cache ảnh: {cache_items} mục ({cache_mb:.1} MB)"
            ),
            None => format!("Cache ảnh GPU: {cache_items} mục ({cache_mb:.1} MB)"),
        };
        let st_reclaim = self.store.clone();
        let memory_group = div()
            .w_full()
            .rounded(px(12.0))
            .bg(pal.surface)
            .border_1()
            .border_color(pal.border)
            .px(px(12.0))
            .py(px(10.0))
            .flex()
            .items_center()
            .justify_between()
            .gap(px(10.0))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(9.0))
                    .min_w_0()
                    .flex_1()
                    .child(
                        div()
                            .size(px(28.0))
                            .rounded(px(8.0))
                            .bg(pal.accent_soft)
                            .border_1()
                            .border_color(pal.accent_border)
                            .flex()
                            .items_center()
                            .justify_center()
                            .flex_shrink_0()
                            .child(icon(IconKind::Sliders, 14.5, pal.accent_fg)),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap(px(2.0))
                            .min_w_0()
                            .child(
                                div()
                                    .text_size(px(12.5))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(pal.text)
                                    .child(t(lang, "Bộ nhớ đang dùng", "Memory usage")),
                            )
                            .child(
                                div()
                                    .text_size(px(11.5))
                                    .text_color(pal.muted)
                                    .child(mem_desc),
                            ),
                    ),
            )
            .child(
                div()
                    .id("set-ram-reclaim-now")
                    .px(px(11.0))
                    .py(px(6.0))
                    .rounded(px(8.0))
                    .bg(pal.accent)
                    .text_size(px(12.0))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(pal.accent_ink)
                    .cursor_pointer()
                    .flex_shrink_0()
                    .hover(|s| s.opacity(0.9))
                    .on_click(move |_, _, cx| {
                        cx.stop_propagation();
                        crate::app::reclaim_memory_now(st_reclaim.clone(), true, true, cx);
                    })
                    .child(t(lang, "Giải phóng RAM ngay", "Free RAM now")),
            );

        div()
            .flex()
            .flex_col()
            .gap(px(8.0))
            .child(section_title(
                t(lang, "Giao diện & hiển thị", "Appearance & display"),
                pal,
            ))
            .child(appearance_group)
            .child(
                div()
                    .mt(px(4.0))
                    .child(section_title(
                        t(lang, "Soạn thảo tin nhắn", "Message composing"),
                        pal,
                    )),
            )
            .child(composing_group)
            .child(
                div()
                    .mt(px(4.0))
                    .child(section_title(
                        t(lang, "Bộ nhớ & Hiệu năng (RAM)", "Memory & Performance (RAM)"),
                        pal,
                    )),
            )
            .child(memory_group)
            .into_any_element()
    }

    // -----------------------------------------------------------------------
    // Tab Chung 2: Thông báo & âm thanh
    // -----------------------------------------------------------------------

    fn render_notifications_tab(
        &self,
        lang: Lang,
        cfg: &window_state::ShellSettings,
        pal: Palette,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let st_noti = self.store.clone();
        let st_preview = self.store.clone();
        let st_focus = self.store.clone();
        let noti_group = div()
            .w_full()
            .rounded(px(12.0))
            .bg(pal.surface)
            .border_1()
            .border_color(pal.border)
            .overflow_hidden()
            .flex()
            .flex_col()
            .child(grouped_toggle_row(
                "set-notifications",
                IconKind::Bell,
                t(lang, "Thông báo desktop (tổng)", "Desktop notifications (global)"),
                t(
                    lang,
                    "Công tắc tổng cho thông báo hệ thống của Zalo, LINE và Telegram",
                    "Master switch for desktop alerts across Zalo, LINE and Telegram",
                ),
                cfg.notifications,
                false,
                false,
                pal,
                move |v, window, cx| {
                    apply_shell_patch(&st_noti, json!({ "notifications": v }), Some(window), cx);
                },
            ))
            .child(grouped_toggle_row(
                "set-notify-hide",
                IconKind::EyeOff,
                t(lang, "Ẩn nội dung trên thông báo", "Hide message preview"),
                t(
                    lang,
                    "Chỉ hiện tên người gửi để bảo mật màn hình",
                    "Show sender name only for screen privacy",
                ),
                cfg.notify_hide_preview,
                !cfg.notifications,
                true,
                pal,
                move |v, window, cx| {
                    apply_shell_patch(
                        &st_preview,
                        json!({ "notify_hide_preview": v }),
                        Some(window),
                        cx,
                    );
                },
            ))
            .child(grouped_toggle_row(
                "set-notify-focus",
                IconKind::Chat,
                t(
                    lang,
                    "Thông báo cả khi đang mở cửa sổ",
                    "Notify while window is focused",
                ),
                t(
                    lang,
                    "Vẫn bắn thông báo khi DPChat đang hiện phía trước",
                    "Send alerts even when DPChat is in foreground",
                ),
                cfg.notify_when_focused,
                !cfg.notifications,
                true,
                pal,
                move |v, window, cx| {
                    apply_shell_patch(
                        &st_focus,
                        json!({ "notify_when_focused": v }),
                        Some(window),
                        cx,
                    );
                },
            ));

        div()
            .flex()
            .flex_col()
            .gap(px(10.0))
            .child(section_title(
                t(lang, "Thông báo hệ thống", "System notifications"),
                pal,
            ))
            .child(noti_group)
            .child(
                div()
                    .mt(px(4.0))
                    .child(section_title(
                        t(lang, "Âm thanh & nhạc chuông", "Sounds & ringtones"),
                        pal,
                    )),
            )
            .child(self.render_sound_tab(lang, cfg, pal, cx))
            .into_any_element()
    }

    // -----------------------------------------------------------------------
    // Tab Chung 3: Đồng bộ đa nền tảng & Lưu trữ
    // -----------------------------------------------------------------------

    fn render_sync_storage_tab(
        &self,
        lang: Lang,
        cfg: &window_state::ShellSettings,
        pal: Palette,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let (zalo_logged, line_logged) = {
            let s = self.store.read(cx);
            (s.logged_in, s.line_logged_in)
        };
        let auto_sync_on = crate::app::startup_sync::is_enabled(cfg);
        let summary_opt = crate::app::startup_sync::format_platform_sync_summary(
            &cfg.last_auto_sync_ts_by_platform,
            0,
            0,
        );
        let last_sync_desc = if let Some(summary) = summary_opt {
            if lang.is_en() {
                format!("Runs silently on startup across platforms · {summary}")
            } else {
                format!("Chạy im lặng mỗi khi mở DPChat · {summary}")
            }
        } else {
            t(
                lang,
                "Tự động kéo bù tin nhắn & thu hồi im lặng cho mọi nền tảng đang đăng nhập khi mở app.",
                "Silently catch up missed messages & recalls for all logged-in platforms on startup.",
            )
            .to_string()
        };
        let st_toggle = self.store.clone();
        let st_sync_all = self.store.clone();

        let platform_status_row = |id: &'static str,
                                   name: &'static str,
                                   dot_rgb: u32,
                                   connected: bool,
                                   upcoming: bool,
                                   platform_enabled: bool,
                                   last_ts: Option<String>,
                                   target: SettingsTab,
                                   with_divider: bool| {
            let view_jump = cx.entity();
            let status_txt = if upcoming {
                t(lang, "Sắp ra mắt · Sẵn khung đồng bộ", "Upcoming · Ready").to_string()
            } else if !connected {
                t(lang, "Chưa đăng nhập", "Not signed in").to_string()
            } else if !auto_sync_on || !platform_enabled {
                t(lang, "Đang tắt tự đồng bộ", "Auto-sync paused").to_string()
            } else if let Some(ts) = last_ts {
                if lang.is_en() {
                    format!("Synced {ts}")
                } else {
                    format!("Đồng bộ gần nhất: {ts}")
                }
            } else {
                t(lang, "Sẵn sàng tự đồng bộ khi mở app", "Ready on next startup").to_string()
            };
            div()
                .id(id)
                .w_full()
                .px(px(12.0))
                .py(px(8.0))
                .when(with_divider, |d| d.border_t_1().border_color(pal.line_soft))
                .flex()
                .items_center()
                .justify_between()
                .gap(px(10.0))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(9.0))
                        .min_w_0()
                        .flex_1()
                        .child(
                            div()
                                .size(px(8.0))
                                .rounded_full()
                                .flex_shrink_0()
                                .bg(if connected {
                                    hex(dot_rgb)
                                } else {
                                    pal.faint
                                }),
                        )
                        .child(
                            div()
                                .flex()
                                .flex_col()
                                .gap(px(1.0))
                                .min_w_0()
                                .child(
                                    div()
                                        .text_size(px(12.5))
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(pal.text)
                                        .child(name),
                                )
                                .child(
                                    div()
                                        .text_size(px(11.0))
                                        .text_color(pal.muted)
                                        .truncate()
                                        .child(status_txt),
                                ),
                        ),
                )
                .child(
                    div()
                        .id((id, 1usize))
                        .px(px(9.0))
                        .py(px(4.5))
                        .rounded(px(7.0))
                        .bg(pal.surface2)
                        .border_1()
                        .border_color(pal.border)
                        .text_size(px(11.0))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(pal.text2)
                        .cursor_pointer()
                        .hover(move |s| s.bg(pal.surface3))
                        .on_click(move |_, _, cx| {
                            cx.stop_propagation();
                            view_jump.update(cx, |this, cx| {
                                this.select_tab(target, cx);
                            });
                        })
                        .child(t(lang, "Cấu hình →", "Configure →")),
                )
        };

        let zalo_ts = crate::app::startup_sync::format_single_platform_ts(
            &cfg.last_auto_sync_ts_by_platform,
            crate::app::startup_sync::SyncPlatform::Zalo,
        );
        let line_ts = crate::app::startup_sync::format_single_platform_ts(
            &cfg.last_auto_sync_ts_by_platform,
            crate::app::startup_sync::SyncPlatform::Line,
        );

        let eff_dir = window_state::effective_download_dir();
        let eff_str = eff_dir.to_string_lossy().to_string();
        let is_custom = !cfg.download_dir.trim().is_empty();
        let st_pick = self.store.clone();
        let st_rst = self.store.clone();
        let st_stor = self.store.clone();
        let title_pick = t(
            lang,
            "Chọn thư mục tải xuống mặc định",
            "Choose default download folder",
        )
        .to_string();

        let data_dir = zalo_app::default_data_dir().ok();
        let is_portable = std::env::current_exe()
            .ok()
            .and_then(|p| p.parent().map(|d| d.join("portable.mode").is_file()))
            .unwrap_or(false);
        let data_path_str = data_dir
            .as_ref()
            .map(|p| p.display().to_string())
            .unwrap_or_else(|| "—".to_string());
        let badge_label = if is_portable {
            t(
                lang,
                "Thư mục dữ liệu DPChat (Portable)",
                "DPChat data folder (Portable)",
            )
        } else {
            t(lang, "Thư mục dữ liệu DPChat", "DPChat data folder")
        };

        div()
            .flex()
            .flex_col()
            .gap(px(9.0))
            .child(section_title(
                t(
                    lang,
                    "Đồng bộ ngầm đa nền tảng khi mở ứng dụng",
                    "Multi-platform silent startup sync",
                ),
                pal,
            ))
            .child(
                div()
                    .w_full()
                    .rounded(px(12.0))
                    .bg(pal.surface)
                    .border_1()
                    .border_color(pal.border)
                    .overflow_hidden()
                    .flex()
                    .flex_col()
                    .child(
                        div()
                            .w_full()
                            .px(px(12.0))
                            .py(px(10.0))
                            .flex()
                            .items_center()
                            .gap(px(10.0))
                            .child(icon(IconKind::Sync, 16.0, pal.accent_fg))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w(px(0.0))
                                    .flex()
                                    .flex_col()
                                    .gap(px(2.0))
                                    .child(
                                        div()
                                            .text_size(px(12.5))
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(pal.text)
                                            .child(t(
                                                lang,
                                                "Tự động đồng bộ ngầm khi mở DPChat",
                                                "Auto-sync silently on startup",
                                            )),
                                    )
                                    .child(
                                        div()
                                            .text_size(px(11.0))
                                            .text_color(pal.muted)
                                            .truncate()
                                            .child(last_sync_desc),
                                    ),
                            )
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(px(6.0))
                                    .flex_shrink_0()
                                    .child(
                                        div()
                                            .id("set-sync-now-all")
                                            .px(px(9.0))
                                            .py(px(4.5))
                                            .rounded(px(7.0))
                                            .bg(pal.surface2)
                                            .border_1()
                                            .border_color(pal.border)
                                            .text_size(px(11.0))
                                            .font_weight(FontWeight::MEDIUM)
                                            .text_color(pal.text)
                                            .cursor_pointer()
                                            .hover(move |s| s.bg(pal.surface3))
                                            .on_click(move |_, _, cx| {
                                                cx.stop_propagation();
                                                crate::app::startup_sync::trigger_all_logged_in_platforms(
                                                    st_sync_all.clone(),
                                                    "manual_settings",
                                                    cx,
                                                );
                                                st_sync_all.update(cx, |s, cx| {
                                                    s.show_toast(
                                                        "Đã kích hoạt đồng bộ ngầm cho các nền tảng đang đăng nhập",
                                                        false,
                                                        cx,
                                                    );
                                                });
                                            })
                                            .child(t(lang, "Đồng bộ ngay", "Sync now")),
                                    )
                                    .child(
                                        div()
                                            .id("set-toggle-auto-sync-startup")
                                            .px(px(10.0))
                                            .py(px(4.5))
                                            .rounded(px(7.0))
                                            .bg(if auto_sync_on {
                                                pal.accent_soft
                                            } else {
                                                pal.surface3
                                            })
                                            .border_1()
                                            .border_color(if auto_sync_on {
                                                pal.accent_border
                                            } else {
                                                pal.border
                                            })
                                            .text_size(px(11.5))
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(if auto_sync_on {
                                                pal.accent_fg
                                            } else {
                                                pal.muted
                                            })
                                            .cursor_pointer()
                                            .on_click(move |_, _, cx| {
                                                cx.stop_propagation();
                                                crate::app::startup_sync::set_enabled(
                                                    &st_toggle,
                                                    !auto_sync_on,
                                                    cx,
                                                );
                                            })
                                            .child(if auto_sync_on {
                                                t(lang, "Đang bật", "Enabled")
                                            } else {
                                                t(lang, "Đang tắt", "Disabled")
                                            }),
                                    ),
                            ),
                    )
                    .child(platform_status_row(
                        "set-sync-row-zalo",
                        "Zalo",
                        0x0068ff,
                        zalo_logged,
                        false,
                        true,
                        zalo_ts,
                        SettingsTab::Zalo,
                        true,
                    ))
                    .child(platform_status_row(
                        "set-sync-row-line",
                        "LINE",
                        0x06c755,
                        line_logged,
                        false,
                        cfg.line_auto_sync,
                        line_ts,
                        SettingsTab::Line,
                        true,
                    ))
                    .child(platform_status_row(
                        "set-sync-row-telegram",
                        "Telegram",
                        0x2aabee,
                        false,
                        true,
                        cfg.telegram_auto_sync,
                        None,
                        SettingsTab::Telegram,
                        true,
                    )),
            )
            .child(
                div()
                    .mt(px(4.0))
                    .child(section_title(
                        t(lang, "Tải xuống & lưu trữ chung", "Downloads & shared storage"),
                        pal,
                    )),
            )
            .child(
                div()
                    .w_full()
                    .px(px(12.0))
                    .py(px(8.5))
                    .rounded(px(11.0))
                    .bg(pal.surface)
                    .border_1()
                    .border_color(pal.border)
                    .flex()
                    .items_center()
                    .gap(px(10.0))
                    .child(icon(IconKind::Folder, 16.0, pal.accent_fg))
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(0.0))
                            .flex()
                            .flex_col()
                            .gap(px(2.0))
                            .child(
                                div()
                                    .text_size(px(12.5))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(pal.text)
                                    .child(t(
                                        lang,
                                        "Thư mục tải xuống mặc định",
                                        "Default download folder",
                                    )),
                            )
                            .child(
                                div()
                                    .text_size(px(11.0))
                                    .text_color(pal.muted)
                                    .truncate()
                                    .child(eff_str),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(6.0))
                            .flex_shrink_0()
                            .child(
                                div()
                                    .id("set-dl-pick")
                                    .px(px(9.0))
                                    .py(px(5.0))
                                    .rounded(px(7.0))
                                    .bg(hexa(pal.accent_rgb, if pal.is_dark { 0.14 } else { 0.08 }))
                                    .border_1()
                                    .border_color(hexa(pal.accent_rgb, 0.24))
                                    .flex()
                                    .items_center()
                                    .gap(px(5.0))
                                    .text_size(px(11.5))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(pal.accent_fg)
                                    .cursor_pointer()
                                    .hover(move |s| s.bg(hexa(pal.accent_rgb, if pal.is_dark { 0.22 } else { 0.14 })))
                                    .on_click(move |_, _, cx| {
                                        cx.stop_propagation();
                                        let st = st_pick.clone();
                                        let title = title_pick.clone();
                                        let init = eff_dir.clone();
                                        cx.spawn(async move |cx: &mut AsyncApp| {
                                            let picked = crate::app::spawn_bg(async move {
                                                crate::app::pick_folder_native(&title, Some(&init))
                                                    .await
                                            })
                                            .await
                                            .ok()
                                            .flatten();
                                            if let Some(dir) = picked {
                                                let _ = cx.update(|cx| {
                                                    apply_shell_patch(
                                                        &st,
                                                        json!({ "download_dir": dir }),
                                                        None,
                                                        cx,
                                                    );
                                                });
                                            }
                                        })
                                        .detach();
                                    })
                                    .child(icon(IconKind::Folder, 12.5, pal.accent_fg))
                                    .child(t(lang, "Chọn thư mục", "Choose")),
                            )
                            .when(is_custom, |el| {
                                el.child(
                                    div()
                                        .id("set-dl-reset")
                                        .px(px(8.0))
                                        .py(px(5.0))
                                        .rounded(px(7.0))
                                        .bg(pal.surface2)
                                        .border_1()
                                        .border_color(pal.border)
                                        .flex()
                                        .items_center()
                                        .gap(px(4.0))
                                        .text_size(px(11.5))
                                        .text_color(pal.muted)
                                        .cursor_pointer()
                                        .hover(move |s| s.bg(pal.surface3))
                                        .on_click(move |_, window, cx| {
                                            cx.stop_propagation();
                                            apply_shell_patch(
                                                &st_rst,
                                                json!({ "download_dir": "" }),
                                                Some(window),
                                                cx,
                                            );
                                        })
                                        .child(icon(IconKind::Refresh, 11.5, pal.muted))
                                        .child(t(lang, "Mặc định", "Reset")),
                                )
                            })
                            .child({
                                let pie_fg = if pal.is_dark { hex(0xa78bfa) } else { hex(0x6d28d9) };
                                div()
                                    .id("set-open-storage")
                                    .px(px(9.0))
                                    .py(px(5.0))
                                    .rounded(px(7.0))
                                    .bg(hexa(0x8b5cf6, if pal.is_dark { 0.16 } else { 0.09 }))
                                    .border_1()
                                    .border_color(hexa(0x8b5cf6, 0.26))
                                    .flex()
                                    .items_center()
                                    .gap(px(5.0))
                                    .text_size(px(11.5))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(pie_fg)
                                    .cursor_pointer()
                                    .hover(move |s| s.bg(hexa(0x8b5cf6, if pal.is_dark { 0.24 } else { 0.16 })))
                                    .on_click(move |_, _, cx| {
                                        cx.stop_propagation();
                                        st_stor.update(cx, |s, cx| {
                                            s.settings_open = false;
                                            s.storage_modal_open = true;
                                            cx.notify();
                                        });
                                    })
                                    .child(icon(IconKind::PieChart, 12.5, pie_fg))
                                    .child(t(lang, "Dung lượng", "Storage"))
                            }),
                    ),
            )
            .child(
                div()
                    .w_full()
                    .px(px(12.0))
                    .py(px(8.5))
                    .rounded(px(11.0))
                    .bg(pal.surface)
                    .border_1()
                    .border_color(pal.border)
                    .flex()
                    .items_center()
                    .gap(px(10.0))
                    .child(icon(IconKind::Folder, 16.0, pal.accent_fg))
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(0.0))
                            .flex()
                            .flex_col()
                            .gap(px(2.0))
                            .child(
                                div()
                                    .text_size(px(12.5))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(pal.text)
                                    .child(badge_label),
                            )
                            .child(
                                div()
                                    .text_size(px(11.0))
                                    .text_color(pal.muted)
                                    .truncate()
                                    .child(data_path_str),
                            ),
                    )
                    .when_some(data_dir, |el, dir_to_open| {
                        el.child(
                            div()
                                .id("set-open-data-dir")
                                .px(px(9.0))
                                .py(px(5.0))
                                .rounded(px(7.0))
                                .bg(hexa(pal.accent_rgb, if pal.is_dark { 0.14 } else { 0.08 }))
                                .border_1()
                                .border_color(hexa(pal.accent_rgb, 0.24))
                                .flex()
                                .items_center()
                                .gap(px(5.0))
                                .text_size(px(11.5))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(pal.accent_fg)
                                .cursor_pointer()
                                .hover(move |s| s.bg(hexa(pal.accent_rgb, if pal.is_dark { 0.22 } else { 0.14 })))
                                .on_click(move |_, _, cx| {
                                    cx.stop_propagation();
                                    let _ = open::that(&dir_to_open);
                                })
                                .child(icon(IconKind::Folder, 12.5, pal.accent_fg))
                                .child(t(lang, "Mở thư mục", "Open folder")),
                        )
                    }),
            )
            .into_any_element()
    }

    // -----------------------------------------------------------------------
    // Thẻ Khoá ứng dụng PIN 6 số dùng chung toàn DPChat (nằm trong Bảo mật & hệ thống)
    // -----------------------------------------------------------------------

    fn render_app_lock_card(&self, lang: Lang, pal: Palette, cx: &mut Context<Self>) -> AnyElement {
        use crate::app::app_lock::{IdleTimer, INTERVALS};

        let lock = &self.store.read(cx).app_lock;
        let timer = lock.timer;
        let pin_store = self.store.clone();
        let timer_store = self.store.clone();
        let desc = if lock.enabled {
            t(
                lang,
                "Nhấn Ctrl+L để khoá ngay toàn bộ DPChat (Zalo, LINE, Telegram)",
                "Press Ctrl+L to lock all of DPChat immediately",
            )
        } else {
            t(
                lang,
                "Nhấn Ctrl+L để tạo mã PIN 6 số bảo vệ toàn bộ ứng dụng",
                "Press Ctrl+L to create a 6-digit PIN protecting the whole app",
            )
        };
        let mut group = div()
            .w_full()
            .rounded(px(12.0))
            .bg(pal.surface)
            .border_1()
            .border_color(pal.border)
            .flex()
            .flex_col()
            .child(grouped_toggle_row(
                "app-pin",
                IconKind::Lock,
                t(lang, "Khoá ứng dụng", "App lock"),
                desc,
                lock.enabled,
                lock.busy,
                false,
                pal,
                move |_, _, cx| super::app_lock::configure(&pin_store, cx),
            ));
        if lock.enabled {
            group = group.child(grouped_toggle_row(
                "app-auto-lock",
                IconKind::Clock,
                t(lang, "Tự khoá", "Auto-lock"),
                t(
                    lang,
                    "Khoá khi không thao tác trong DPChat",
                    "Lock after inactivity in DPChat",
                ),
                timer.enabled,
                lock.busy,
                true,
                pal,
                move |enabled, _, cx| {
                    super::app_lock::set_timer(&timer_store, IdleTimer { enabled, ..timer }, cx);
                },
            ));
            if timer.enabled {
                let options = INTERVALS
                    .into_iter()
                    .map(|minutes| {
                        let store = self.store.clone();
                        seg_btn(
                            ("pin-idle", minutes as usize),
                            None,
                            minutes.to_string(),
                            timer.minutes == minutes,
                            pal,
                            move |_, cx| {
                                super::app_lock::set_timer(
                                    &store,
                                    IdleTimer { minutes, ..timer },
                                    cx,
                                );
                            },
                        )
                    })
                    .collect();
                group = group.child(grouped_seg_row(
                    IconKind::Clock,
                    t(lang, "Tự khoá sau (phút)", "Auto-lock after (minutes)"),
                    true,
                    pal,
                    options,
                ));
            }
        }
        group.into_any_element()
    }

    // -----------------------------------------------------------------------
    // Tab Nền tảng 1: ZALO (tách biệt hoàn toàn khỏi LINE & Telegram)
    // -----------------------------------------------------------------------

    fn render_zalo_tab(
        &self,
        lang: Lang,
        cfg: &window_state::ShellSettings,
        hidden_pin_count: usize,
        pal: Palette,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let (logged_in, me_name, my_uid, saved_cnt, nuc_st) = {
            let s = self.store.read(cx);
            (
                s.logged_in,
                s.me.name.clone(),
                s.my_uid.clone(),
                s.saved_accounts.len(),
                s.nuc_vault.clone(),
            )
        };
        let st_switch = self.store.clone();
        let st_qr = self.store.clone();
        let st_legacy = self.store.clone();
        let st_stor = self.store.clone();
        let st_sync = self.store.clone();

        let account_card = div()
            .w_full()
            .p(px(12.0))
            .rounded(px(12.0))
            .bg(pal.surface)
            .border_1()
            .border_color(if logged_in {
                hexa(0x0068ff, if pal.is_dark { 0.35 } else { 0.28 })
            } else {
                pal.border
            })
            .flex()
            .items_center()
            .justify_between()
            .gap(px(10.0))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(10.0))
                    .min_w_0()
                    .flex_1()
                    .child(
                        div()
                            .size(px(36.0))
                            .rounded(px(10.0))
                            .bg(hex(0x0068ff))
                            .flex()
                            .items_center()
                            .justify_center()
                            .flex_shrink_0()
                            .text_size(px(14.0))
                            .font_weight(FontWeight::BOLD)
                            .text_color(hex(0xffffff))
                            .child("Z"),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap(px(2.0))
                            .min_w_0()
                            .child(
                                div()
                                    .text_size(px(13.0))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(pal.text)
                                    .truncate()
                                    .child(if logged_in {
                                        if me_name.trim().is_empty() {
                                            format!("Zalo · UID {my_uid}")
                                        } else {
                                            me_name
                                        }
                                    } else {
                                        t(lang, "Zalo chưa đăng nhập", "Zalo not signed in")
                                            .to_string()
                                    }),
                            )
                            .child(
                                div()
                                    .text_size(px(11.0))
                                    .text_color(pal.muted)
                                    .truncate()
                                    .child(if logged_in {
                                        format!("UID: {my_uid} · {saved_cnt} tài khoản đã lưu")
                                    } else {
                                        t(
                                            lang,
                                            "Quét mã QR để kết nối tài khoản Zalo cá nhân",
                                            "Scan QR code to connect your Zalo account",
                                        )
                                        .to_string()
                                    }),
                            ),
                    ),
            )
            .child(if logged_in {
                div()
                    .id("set-zalo-accounts-btn")
                    .px(px(10.0))
                    .py(px(5.5))
                    .rounded(px(8.0))
                    .bg(hexa(0x0068ff, if pal.is_dark { 0.18 } else { 0.10 }))
                    .border_1()
                    .border_color(hexa(0x0068ff, 0.32))
                    .text_size(px(11.5))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(hex(0x0068ff))
                    .cursor_pointer()
                    .hover(move |s| s.bg(hexa(0x0068ff, if pal.is_dark { 0.26 } else { 0.16 })))
                    .on_click(move |_, _, cx| {
                        cx.stop_propagation();
                        st_switch.update(cx, |s, cx| {
                            s.settings_open = false;
                            s.account_switcher_open = true;
                            cx.notify();
                        });
                    })
                    .child(t(lang, "Đa tài khoản", "Accounts"))
                    .into_any_element()
            } else {
                div()
                    .id("set-zalo-login-btn")
                    .px(px(10.0))
                    .py(px(5.5))
                    .rounded(px(8.0))
                    .bg(hex(0x0068ff))
                    .text_size(px(11.5))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(hex(0xffffff))
                    .cursor_pointer()
                    .hover(|s| s.opacity(0.9))
                    .on_click(move |_, _, cx| {
                        cx.stop_propagation();
                        st_qr.update(cx, |s, cx| {
                            s.settings_open = false;
                            cx.notify();
                        });
                        crate::app::line_actions::switch_platform(
                            st_qr.clone(),
                            crate::app::store::PlatformKind::Zalo,
                            cx,
                        );
                    })
                    .child(t(lang, "Đăng nhập Zalo", "Sign in Zalo"))
                    .into_any_element()
            });

        let zalo_data_card = div()
            .w_full()
            .p(px(12.0))
            .rounded(px(12.0))
            .bg(pal.surface)
            .border_1()
            .border_color(pal.border)
            .flex()
            .flex_wrap()
            .items_center()
            .gap(px(8.0))
            .child(
                div()
                    .id("set-zalo-import-legacy")
                    .px(px(10.0))
                    .py(px(6.0))
                    .rounded(px(8.0))
                    .bg(pal.accent)
                    .flex()
                    .items_center()
                    .gap(px(6.0))
                    .text_size(px(11.5))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(pal.accent_ink)
                    .cursor_pointer()
                    .hover(|s| s.opacity(0.9))
                    .on_click(move |_, _, cx| {
                        cx.stop_propagation();
                        crate::app::social_actions::open_legacy_import_modal(
                            st_legacy.clone(),
                            cx,
                        );
                    })
                    .child(icon(IconKind::Download, 13.0, pal.accent_ink))
                    .child(t(lang, "Lấy dữ liệu Zalo cũ", "Import legacy Zalo")),
            )
            .child(
                div()
                    .id("set-zalo-sync-phone")
                    .px(px(10.0))
                    .py(px(6.0))
                    .rounded(px(8.0))
                    .bg(pal.surface2)
                    .border_1()
                    .border_color(pal.border)
                    .flex()
                    .items_center()
                    .gap(px(6.0))
                    .text_size(px(11.5))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(pal.text)
                    .cursor_pointer()
                    .hover(move |s| s.bg(pal.surface3))
                    .on_click(move |_, _, cx| {
                        cx.stop_propagation();
                        st_sync.update(cx, |s, cx| {
                            s.settings_open = false;
                            s.sync_open = true;
                            cx.notify();
                        });
                    })
                    .child(icon(IconKind::Sync, 13.0, pal.accent_fg))
                    .child(t(lang, "Đồng bộ từ điện thoại", "Sync from phone")),
            )
            .child(
                div()
                    .id("set-zalo-storage-btn")
                    .px(px(10.0))
                    .py(px(6.0))
                    .rounded(px(8.0))
                    .bg(pal.surface2)
                    .border_1()
                    .border_color(pal.border)
                    .flex()
                    .items_center()
                    .gap(px(6.0))
                    .text_size(px(11.5))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(pal.text)
                    .cursor_pointer()
                    .hover(move |s| s.bg(pal.surface3))
                    .on_click(move |_, _, cx| {
                        cx.stop_propagation();
                        st_stor.update(cx, |s, cx| {
                            s.settings_open = false;
                            s.storage_modal_open = true;
                            cx.notify();
                        });
                    })
                    .child(icon(IconKind::PieChart, 13.0, pal.accent_fg))
                    .child(t(lang, "Dung lượng Zalo", "Zalo storage")),
            );

        let zalo_nuc_card = {
            let st_zalo_pull = self.store.clone();
            let st_zalo_stop = self.store.clone();
            let st_zalo_ref = self.store.clone();
            let st_zalo_tog = self.store.clone();
            let has_token = crate::app::nuc_vault::load_vault_token().is_some();

            let mode_label = if !nuc_st.online {
                t(lang, "Chưa kết nối NUC", "NUC offline")
            } else {
                match nuc_st.zalo_mode.as_str() {
                    "guarding" => t(lang, "Đang trực gác 24/7", "Guarding 24/7"),
                    "standby" => t(lang, "Đang chờ PC (Standby)", "Standby (PC active)"),
                    "expired" => t(lang, "Phiên NUC hết hạn", "NUC session expired"),
                    _ => t(lang, "Chưa kích hoạt", "Inactive"),
                }
            };

            let status_desc = if !has_token {
                t(
                    lang,
                    "Chưa tìm thấy tệp nuc-vault.token trong thư mục dữ liệu DPChat.",
                    "Missing nuc-vault.token in DPChat data folder.",
                )
                .to_string()
            } else if !nuc_st.online {
                if nuc_st.last_error.is_empty() {
                    format!("Đang kết nối tới {}…", cfg.nuc_vault_url)
                } else {
                    format!("{} ({})", cfg.nuc_vault_url, nuc_st.last_error)
                }
            } else if !nuc_st.zalo_last_error.is_empty() {
                nuc_st.zalo_last_error.clone()
            } else if nuc_st.zalo_has_session {
                format!(
                    "Trạng thái: {} · {} tin thu hồi Zalo đã lưu ({} tin tạm · chỉ chạy LAN {})",
                    mode_label,
                    nuc_st.zalo_recalled_count,
                    nuc_st.zalo_cached_count,
                    cfg.nuc_vault_url
                )
            } else {
                format!(
                    "Trạng thái: {} · Tự đồng bộ phiên mã hoá qua LAN ({}) trong 15s, bàn giao khi tắt DPChat (chỉ-đọc, không đá PC).",
                    mode_label, cfg.nuc_vault_url
                )
            };

            let mut actions_row = div()
                .w_full()
                .px(px(12.0))
                .py(px(9.0))
                .border_t_1()
                .border_color(pal.line_soft)
                .flex()
                .flex_wrap()
                .items_center()
                .gap(px(8.0))
                .child(
                    div()
                        .id("set-nuc-zalo-pull")
                        .px(px(10.0))
                        .py(px(6.0))
                        .rounded(px(8.0))
                        .bg(hex(0x0068ff))
                        .flex()
                        .items_center()
                        .gap(px(5.0))
                        .text_size(px(11.5))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(hex(0xffffff))
                        .cursor_pointer()
                        .hover(|s| s.opacity(0.9))
                        .on_click(move |_, _, cx| {
                            cx.stop_propagation();
                            crate::app::nuc_vault::pull_zalo_recalled_now(
                                st_zalo_pull.clone(),
                                cx,
                            );
                        })
                        .child(icon(IconKind::Download, 12.5, hex(0xffffff)))
                        .child(if nuc_st.zalo_pulling {
                            t(lang, "Đang kéo từ NUC…", "Pulling…")
                        } else {
                            t(lang, "Kéo tin thu hồi Zalo ngay", "Pull Zalo recalls")
                        }),
                );

            if nuc_st.zalo_has_session {
                actions_row = actions_row.child(
                    div()
                        .id("set-nuc-zalo-stop")
                        .px(px(9.0))
                        .py(px(6.0))
                        .rounded(px(8.0))
                        .bg(pal.surface2)
                        .border_1()
                        .border_color(pal.border)
                        .text_size(px(11.5))
                        .text_color(pal.danger)
                        .cursor_pointer()
                        .hover(move |s| s.bg(pal.surface3))
                        .on_click(move |_, _, cx| {
                            cx.stop_propagation();
                            crate::app::nuc_vault::stop_nuc_zalo(st_zalo_stop.clone(), cx);
                        })
                        .child(t(lang, "Dừng trực Zalo trên NUC", "Stop NUC Zalo guard")),
                );
            }

            actions_row = actions_row.child(
                div()
                    .id("set-nuc-zalo-refresh")
                    .px(px(9.0))
                    .py(px(6.0))
                    .rounded(px(8.0))
                    .bg(pal.surface2)
                    .border_1()
                    .border_color(pal.border)
                    .text_size(px(11.5))
                    .text_color(pal.text)
                    .cursor_pointer()
                    .hover(move |s| s.bg(pal.surface3))
                    .on_click(move |_, _, cx| {
                        cx.stop_propagation();
                        crate::app::nuc_vault::refresh_status(st_zalo_ref.clone(), cx);
                    })
                    .child(if nuc_st.checking {
                        t(lang, "Đang kiểm tra…", "Checking…")
                    } else {
                        t(lang, "Làm mới", "Refresh")
                    }),
            );

            div()
                .w_full()
                .rounded(px(12.0))
                .bg(pal.surface)
                .border_1()
                .border_color(if nuc_st.online && nuc_st.zalo_has_session {
                    hexa(0x0068ff, if pal.is_dark { 0.35 } else { 0.28 })
                } else {
                    pal.border
                })
                .overflow_hidden()
                .flex()
                .flex_col()
                .child(grouped_toggle_row(
                    "set-nuc-zalo-enabled",
                    IconKind::Cloud,
                    t(
                        lang,
                        "Trạm lưu tin 24/7 trên Intel NUC (Zalo Auto-Handover)",
                        "Intel NUC 24/7 Vault (Zalo Auto-Handover)",
                    ),
                    status_desc,
                    cfg.nuc_vault_zalo_enabled,
                    false,
                    false,
                    pal,
                    move |v, window, cx| {
                        apply_shell_patch(
                            &st_zalo_tog,
                            json!({ "nuc_vault_zalo_enabled": v }),
                            Some(window),
                            cx,
                        );
                        if !v {
                            crate::app::nuc_vault::stop_nuc_zalo(st_zalo_tog.clone(), cx);
                        }
                    },
                ))
                .child(actions_row)
        };

        div()
            .flex()
            .flex_col()
            .gap(px(10.0))
            .child(section_title(
                t(lang, "Tài khoản & dữ liệu Zalo", "Zalo account & data"),
                pal,
            ))
            .child(account_card)
            .child(zalo_data_card)
            .child(zalo_nuc_card)
            .child(
                div()
                    .mt(px(4.0))
                    .child(self.render_privacy_tab(lang, cfg, hidden_pin_count, pal, cx)),
            )
            .child(
                div()
                    .mt(px(4.0))
                    .child(section_title(
                        t(
                            lang,
                            "Phản hồi nhanh & cảm xúc Zalo",
                            "Zalo quick replies & reactions",
                        ),
                        pal,
                    )),
            )
            .child(self.render_quick_reply_tab(lang, cfg, pal, cx))
            .into_any_element()
    }

    // -----------------------------------------------------------------------
    // Tab Nền tảng 2: LINE (độc lập hoàn toàn — kết nối trực tiếp Pure Rust)
    // -----------------------------------------------------------------------

    fn render_line_tab(
        &self,
        lang: Lang,
        cfg: &window_state::ShellSettings,
        pal: Palette,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let (
            line_logged,
            line_prof,
            has_e2ee,
            acc_cnt,
            conv_cnt,
            recalled_cnt,
            trash_cnt,
            nuc_st,
        ) = {
            let s = self.store.read(cx);
            (
                s.line_logged_in,
                s.line_profile.clone(),
                s.line_has_e2ee_keys,
                s.line_accounts.len(),
                s.line_conversations.len(),
                s.line_recalled_count,
                s.line_trash_count,
                s.nuc_vault.clone(),
            )
        };
        let line_ts = crate::app::startup_sync::format_single_platform_ts(
            &cfg.last_auto_sync_ts_by_platform,
            crate::app::startup_sync::SyncPlatform::Line,
        );
        let line_dir = zalo_app::default_data_dir()
            .ok()
            .map(|d| d.join("platforms").join("line"));
        let line_dir_str = line_dir
            .as_ref()
            .map(|p| p.display().to_string())
            .unwrap_or_else(|| "—".to_string());

        let st_acc = self.store.clone();
        let st_login = self.store.clone();
        let st_logout = self.store.clone();
        let st_noti = self.store.clone();
        let st_sync_tog = self.store.clone();
        let st_sync_now = self.store.clone();
        let st_clear_cache = self.store.clone();
        let st_album = self.store.clone();
        let st_trash = self.store.clone();

        let line_name = line_prof
            .as_ref()
            .map(|p| p.name.clone())
            .filter(|n| !n.trim().is_empty())
            .unwrap_or_else(|| "Tài khoản LINE".to_string());
        let line_mid = line_prof
            .as_ref()
            .map(|p| p.mid.clone())
            .unwrap_or_default();

        let account_card = div()
            .w_full()
            .p(px(12.0))
            .rounded(px(12.0))
            .bg(pal.surface)
            .border_1()
            .border_color(if line_logged {
                hexa(0x06c755, if pal.is_dark { 0.38 } else { 0.32 })
            } else {
                pal.border
            })
            .flex()
            .items_center()
            .justify_between()
            .gap(px(10.0))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(10.0))
                    .min_w_0()
                    .flex_1()
                    .child(
                        div()
                            .size(px(36.0))
                            .rounded(px(10.0))
                            .bg(hex(0x06c755))
                            .flex()
                            .items_center()
                            .justify_center()
                            .flex_shrink_0()
                            .text_size(px(13.0))
                            .font_weight(FontWeight::BOLD)
                            .text_color(hex(0xffffff))
                            .child("LINE"),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap(px(2.0))
                            .min_w_0()
                            .child(
                                div()
                                    .text_size(px(13.0))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(pal.text)
                                    .truncate()
                                    .child(if line_logged {
                                        line_name
                                    } else {
                                        t(lang, "LINE chưa đăng nhập", "LINE not signed in")
                                            .to_string()
                                    }),
                            )
                            .child(
                                div()
                                    .text_size(px(11.0))
                                    .text_color(pal.muted)
                                    .truncate()
                                    .child(if line_logged {
                                        format!(
                                            "Kết nối trực tiếp · {conv_cnt} hội thoại · {acc_cnt} tài khoản · MID {line_mid}"
                                        )
                                    } else {
                                        t(
                                            lang,
                                            "Kết nối trực tiếp tới máy chủ LINE (Pure Rust, không cần máy chủ trung gian)",
                                            "Direct connection to LINE servers (Pure Rust, no bridge required)",
                                        )
                                        .to_string()
                                    }),
                            ),
                    ),
            )
            .child(if line_logged {
                div()
                    .flex()
                    .items_center()
                    .gap(px(6.0))
                    .flex_shrink_0()
                    .child(
                        div()
                            .id("set-line-accounts-btn")
                            .px(px(10.0))
                            .py(px(5.5))
                            .rounded(px(8.0))
                            .bg(hexa(0x06c755, if pal.is_dark { 0.18 } else { 0.10 }))
                            .border_1()
                            .border_color(hexa(0x06c755, 0.34))
                            .text_size(px(11.5))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(hex(0x06c755))
                            .cursor_pointer()
                            .hover(move |s| s.bg(hexa(0x06c755, if pal.is_dark { 0.26 } else { 0.18 })))
                            .on_click(move |_, _, cx| {
                                cx.stop_propagation();
                                st_acc.update(cx, |s, cx| {
                                    s.settings_open = false;
                                    s.active_platform = crate::app::store::PlatformKind::Line;
                                    s.line_account_modal_open = true;
                                    cx.notify();
                                });
                            })
                            .child(t(lang, "Đa tài khoản", "Accounts")),
                    )
                    .child(
                        div()
                            .id("set-line-logout-btn")
                            .px(px(9.0))
                            .py(px(5.5))
                            .rounded(px(8.0))
                            .bg(pal.surface2)
                            .border_1()
                            .border_color(pal.border)
                            .flex()
                            .items_center()
                            .gap(px(4.0))
                            .text_size(px(11.5))
                            .text_color(pal.danger)
                            .cursor_pointer()
                            .hover(move |s| s.bg(pal.surface3))
                            .on_click(move |_, _, cx| {
                                cx.stop_propagation();
                                st_logout.update(cx, |s, cx| {
                                    s.settings_open = false;
                                    cx.notify();
                                });
                                crate::app::line_actions::line_logout(st_logout.clone(), cx);
                            })
                            .child(icon(IconKind::Logout, 12.5, pal.danger))
                            .child(t(lang, "Đăng xuất", "Sign out")),
                    )
                    .into_any_element()
            } else {
                div()
                    .id("set-line-login-btn")
                    .px(px(10.0))
                    .py(px(5.5))
                    .rounded(px(8.0))
                    .bg(hex(0x06c755))
                    .text_size(px(11.5))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(hex(0xffffff))
                    .cursor_pointer()
                    .hover(|s| s.opacity(0.9))
                    .on_click(move |_, _, cx| {
                        cx.stop_propagation();
                        st_login.update(cx, |s, cx| {
                            s.settings_open = false;
                            cx.notify();
                        });
                        crate::app::line_actions::switch_platform(
                            st_login.clone(),
                            crate::app::store::PlatformKind::Line,
                            cx,
                        );
                    })
                    .child(t(lang, "Đăng nhập LINE", "Sign in LINE"))
                    .into_any_element()
            });

        let e2ee_card = div()
            .w_full()
            .px(px(12.0))
            .py(px(9.5))
            .rounded(px(11.0))
            .bg(if has_e2ee {
                hexa(0x06c755, if pal.is_dark { 0.10 } else { 0.08 })
            } else {
                pal.surface
            })
            .border_1()
            .border_color(if has_e2ee {
                hexa(0x06c755, 0.30)
            } else {
                pal.border
            })
            .flex()
            .items_center()
            .gap(px(10.0))
            .child(icon(
                IconKind::Lock,
                16.0,
                if has_e2ee { hex(0x06c755) } else { pal.muted },
            ))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap(px(2.0))
                    .child(
                        div()
                            .text_size(px(12.5))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(pal.text)
                            .child(if has_e2ee {
                                t(
                                    lang,
                                    "Letter Sealing (E2EE v2) — Đã đồng bộ khoá giải mã",
                                    "Letter Sealing (E2EE v2) — Encryption keys synced",
                                )
                            } else {
                                t(
                                    lang,
                                    "Letter Sealing (E2EE v2) — Chưa có khoá E2EE",
                                    "Letter Sealing (E2EE v2) — No E2EE keys yet",
                                )
                            }),
                    )
                    .child(
                        div()
                            .text_size(px(11.0))
                            .text_color(pal.muted)
                            .whitespace_normal()
                            .child(t(
                                lang,
                                "Tự động mã hoá & giải mã đầu cuối cho tin nhắn chữ, ảnh, video và tệp đính kèm LINE.",
                                "Automatically encrypts & decrypts LINE messages, photos, videos and files end-to-end.",
                            )),
                    ),
            );

        let line_prefs = div()
            .w_full()
            .rounded(px(12.0))
            .bg(pal.surface)
            .border_1()
            .border_color(pal.border)
            .overflow_hidden()
            .flex()
            .flex_col()
            .child(grouped_toggle_row(
                "set-line-notifications",
                IconKind::Bell,
                t(lang, "Thông báo tin nhắn & cuộc gọi LINE", "LINE notifications"),
                if cfg.notifications {
                    t(
                        lang,
                        "Hiển thị thông báo desktop riêng cho tin nhắn và cuộc gọi đến từ LINE",
                        "Show desktop alerts for incoming LINE messages and calls",
                    )
                } else {
                    t(
                        lang,
                        "Đang bị chặn bởi công tắc Thông báo desktop (tổng)",
                        "Muted because global Desktop notifications are turned off",
                    )
                },
                cfg.line_notifications,
                !cfg.notifications,
                false,
                pal,
                move |v, window, cx| {
                    apply_shell_patch(
                        &st_noti,
                        json!({ "line_notifications": v }),
                        Some(window),
                        cx,
                    );
                },
            ))
            .child(grouped_toggle_row(
                "set-line-auto-sync",
                IconKind::Sync,
                t(
                    lang,
                    "Tự động đồng bộ ngầm LINE khi mở DPChat",
                    "Auto-sync LINE silently on startup",
                ),
                if let Some(ts) = line_ts {
                    if lang.is_en() {
                        format!("Catches up top 8 rooms & recalls silently · Last synced: {ts}")
                    } else {
                        format!("Kéo bù ngầm 8 phòng gần nhất & đối chiếu thu hồi · Gần nhất: {ts}")
                    }
                } else {
                    t(
                        lang,
                        "Kéo bù ngầm danh sách phòng & đối chiếu tin thu hồi khi tắt bật lại app",
                        "Silently catch up rooms & recalled messages when reopening DPChat",
                    )
                    .to_string()
                },
                cfg.line_auto_sync,
                !cfg.auto_sync_on_startup,
                true,
                pal,
                move |v, window, cx| {
                    apply_shell_patch(&st_sync_tog, json!({ "line_auto_sync": v }), Some(window), cx);
                },
            ));

        let line_tools = div()
            .w_full()
            .p(px(12.0))
            .rounded(px(12.0))
            .bg(pal.surface)
            .border_1()
            .border_color(pal.border)
            .flex()
            .flex_col()
            .gap(px(9.0))
            .child(
                div()
                    .w_full()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(10.0))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .gap(px(2.0))
                            .child(
                                div()
                                    .text_size(px(12.0))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(pal.text)
                                    .child(t(
                                        lang,
                                        "Thư mục dữ liệu riêng của LINE",
                                        "Dedicated LINE data directory",
                                    )),
                            )
                            .child(
                                div()
                                    .text_size(px(11.0))
                                    .text_color(pal.muted)
                                    .truncate()
                                    .child(line_dir_str),
                            ),
                    )
                    .when_some(line_dir, |el, dir_open| {
                        el.child(
                            div()
                                .id("set-line-open-dir")
                                .px(px(9.0))
                                .py(px(5.0))
                                .rounded(px(7.0))
                                .bg(pal.surface2)
                                .border_1()
                                .border_color(pal.border)
                                .flex()
                                .items_center()
                                .gap(px(5.0))
                                .text_size(px(11.5))
                                .text_color(pal.text)
                                .cursor_pointer()
                                .hover(move |s| s.bg(pal.surface3))
                                .on_click(move |_, _, cx| {
                                    cx.stop_propagation();
                                    let _ = open::that(&dir_open);
                                })
                                .child(icon(IconKind::Folder, 12.5, hex(0x06c755)))
                                .child(t(lang, "Mở thư mục", "Open folder")),
                        )
                    }),
            )
            .child(
                div()
                    .w_full()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap(px(8.0))
                    .child(
                        div()
                            .id("set-line-sync-now")
                            .px(px(10.0))
                            .py(px(6.0))
                            .rounded(px(8.0))
                            .bg(hex(0x06c755))
                            .flex()
                            .items_center()
                            .gap(px(6.0))
                            .text_size(px(11.5))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(hex(0xffffff))
                            .cursor_pointer()
                            .hover(|s| s.opacity(0.9))
                            .on_click(move |_, _, cx| {
                                cx.stop_propagation();
                                crate::app::startup_sync::trigger_line_manual_catchup(
                                    st_sync_now.clone(),
                                    cx,
                                );
                            })
                            .child(icon(IconKind::Sync, 13.0, hex(0xffffff)))
                            .child(t(lang, "Đồng bộ bù LINE ngay", "Sync LINE now")),
                    )
                    .child(
                        div()
                            .id("set-line-clear-cache")
                            .px(px(10.0))
                            .py(px(6.0))
                            .rounded(px(8.0))
                            .bg(pal.surface2)
                            .border_1()
                            .border_color(pal.border)
                            .flex()
                            .items_center()
                            .gap(px(6.0))
                            .text_size(px(11.5))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(pal.text)
                            .cursor_pointer()
                            .hover(move |s| s.bg(pal.surface3))
                            .on_click(move |_, _, cx| {
                                cx.stop_propagation();
                                crate::app::line_actions::line_clear_media_cache(
                                    st_clear_cache.clone(),
                                    cx,
                                );
                            })
                            .child(icon(IconKind::Trash, 13.0, pal.muted))
                            .child(t(lang, "Dọn bộ đệm ảnh/album", "Clear media cache")),
                    )
                    .child(
                        div()
                            .id("set-line-open-albums")
                            .px(px(10.0))
                            .py(px(6.0))
                            .rounded(px(8.0))
                            .bg(pal.surface2)
                            .border_1()
                            .border_color(pal.border)
                            .flex()
                            .items_center()
                            .gap(px(6.0))
                            .text_size(px(11.5))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(pal.text)
                            .cursor_pointer()
                            .hover(move |s| s.bg(pal.surface3))
                            .on_click(move |_, _, cx| {
                                cx.stop_propagation();
                                st_album.update(cx, |s, cx| {
                                    s.settings_open = false;
                                    s.active_platform = crate::app::store::PlatformKind::Line;
                                    cx.notify();
                                });
                                crate::app::line_actions::line_open_albums(
                                    st_album.clone(),
                                    true,
                                    cx,
                                );
                            })
                            .child(icon(IconKind::Image, 13.0, hex(0x06c755)))
                            .child(t(lang, "Kho Album tổng", "All Albums")),
                    )
                    .child(
                        div()
                            .id("set-line-open-trash")
                            .px(px(10.0))
                            .py(px(6.0))
                            .rounded(px(8.0))
                            .bg(pal.surface2)
                            .border_1()
                            .border_color(pal.border)
                            .flex()
                            .items_center()
                            .gap(px(6.0))
                            .text_size(px(11.5))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(pal.text)
                            .cursor_pointer()
                            .hover(move |s| s.bg(pal.surface3))
                            .on_click(move |_, _, cx| {
                                cx.stop_propagation();
                                st_trash.update(cx, |s, cx| {
                                    s.settings_open = false;
                                    s.active_platform = crate::app::store::PlatformKind::Line;
                                    s.line_rail_tab = 4;
                                    cx.notify();
                                });
                                crate::app::line_actions::line_refresh_recalled_and_trash(
                                    st_trash.clone(),
                                    cx,
                                );
                            })
                            .child(icon(IconKind::Trash, 13.0, pal.muted))
                            .child(format!("Thu hồi ({recalled_cnt}) · Rác ({trash_cnt})")),
                    ),
            );

        let nuc_vault_card = {
            let st_nuc_toggle = self.store.clone();
            let st_nuc_ref = self.store.clone();
            let st_nuc_qr = self.store.clone();
            let st_nuc_cancel = self.store.clone();
            let st_nuc_pull = self.store.clone();
            let st_nuc_logout = self.store.clone();
            let qr_img_opt = if !nuc_st.qr_png_b64.trim().is_empty() && !nuc_st.line_logged_in {
                let src = format!("data:image/png;base64,{}", nuc_st.qr_png_b64.trim());
                let (tx, rx) = tokio::sync::oneshot::channel::<String>();
                if let Some(hit) = media_cache::request_image(src, 0, 0, move |k| {
                    let _ = tx.send(k);
                }) {
                    Some(hit)
                } else {
                    let weak = self.store.downgrade();
                    cx.spawn(async move |_, cx: &mut AsyncApp| {
                        if rx.await.is_ok() {
                            let _ = cx.update(|cx| {
                                if let Some(st) = weak.upgrade() {
                                    st.update(cx, |_, cx| cx.notify());
                                }
                            });
                        }
                    })
                    .detach();
                    None
                }
            } else {
                None
            };
            let nuc_desc = if nuc_st.online {
                if nuc_st.line_logged_in {
                    format!(
                        "Đang trực 24/7: {} · E2EE: {} · {} tin thu hồi đã lưu",
                        if nuc_st.line_name.is_empty() {
                            "LINE"
                        } else {
                            nuc_st.line_name.as_str()
                        },
                        if nuc_st.line_has_e2ee { "Đã bật" } else { "Chưa có" },
                        nuc_st.line_recalled_count
                    )
                } else {
                    format!(
                        "NUC đang trực tuyến ({}) · Chưa đăng nhập phiên LINE phụ trên NUC",
                        cfg.nuc_vault_url
                    )
                }
            } else if !nuc_st.last_error.is_empty() {
                nuc_st.last_error.clone()
            } else {
                format!(
                    "Chưa kiểm tra kết nối ({}) · Bấm Làm mới để kết nối Trạm NUC 24/7",
                    cfg.nuc_vault_url
                )
            };

            let mut card = div()
                .w_full()
                .rounded(px(12.0))
                .bg(pal.surface)
                .border_1()
                .border_color(if nuc_st.online && nuc_st.line_logged_in {
                    hexa(0x06c755, if pal.is_dark { 0.36 } else { 0.30 })
                } else {
                    pal.border
                })
                .overflow_hidden()
                .flex()
                .flex_col()
                .child(grouped_toggle_row(
                    "set-nuc-vault-enabled",
                    IconKind::Cloud,
                    t(
                        lang,
                        "Trạm lưu tin 24/7 trên Intel NUC (xem tin thu hồi khi tắt PC)",
                        "Intel NUC 24/7 Message Vault (view recalls while PC is off)",
                    ),
                    nuc_desc,
                    cfg.nuc_vault_enabled,
                    false,
                    false,
                    pal,
                    move |v, window, cx| {
                        apply_shell_patch(
                            &st_nuc_toggle,
                            json!({ "nuc_vault_enabled": v }),
                            Some(window),
                            cx,
                        );
                    },
                ));

            let mut actions_row = div()
                .w_full()
                .px(px(12.0))
                .py(px(9.0))
                .border_t_1()
                .border_color(pal.line_soft)
                .flex()
                .flex_wrap()
                .items_center()
                .gap(px(8.0));

            if nuc_st.online && nuc_st.line_logged_in {
                actions_row = actions_row
                    .child(
                        div()
                            .id("set-nuc-pull-now")
                            .px(px(10.0))
                            .py(px(6.0))
                            .rounded(px(8.0))
                            .bg(hex(0x06c755))
                            .flex()
                            .items_center()
                            .gap(px(5.0))
                            .text_size(px(11.5))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(hex(0xffffff))
                            .cursor_pointer()
                            .hover(|s| s.opacity(0.9))
                            .on_click(move |_, _, cx| {
                                cx.stop_propagation();
                                crate::app::nuc_vault::pull_recalled_now(st_nuc_pull.clone(), cx);
                            })
                            .child(icon(IconKind::Download, 12.5, hex(0xffffff)))
                            .child(if nuc_st.pulling {
                                t(lang, "Đang kéo từ NUC…", "Pulling…")
                            } else {
                                t(lang, "Kéo tin thu hồi từ NUC ngay", "Pull recalls from NUC")
                            }),
                    )
                    .child(
                        div()
                            .id("set-nuc-logout-line")
                            .px(px(9.0))
                            .py(px(6.0))
                            .rounded(px(8.0))
                            .bg(pal.surface2)
                            .border_1()
                            .border_color(pal.border)
                            .text_size(px(11.5))
                            .text_color(pal.danger)
                            .cursor_pointer()
                            .hover(move |s| s.bg(pal.surface3))
                            .on_click(move |_, _, cx| {
                                cx.stop_propagation();
                                crate::app::nuc_vault::logout_nuc_line(st_nuc_logout.clone(), cx);
                            })
                            .child(t(lang, "Ngắt LINE trên NUC", "Disconnect NUC LINE")),
                    );
            } else {
                actions_row = actions_row.child(
                    div()
                        .id("set-nuc-start-qr")
                        .px(px(10.0))
                        .py(px(6.0))
                        .rounded(px(8.0))
                        .bg(hex(0x06c755))
                        .flex()
                        .items_center()
                        .gap(px(5.0))
                        .text_size(px(11.5))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(hex(0xffffff))
                        .cursor_pointer()
                        .hover(|s| s.opacity(0.9))
                        .on_click(move |_, _, cx| {
                            cx.stop_propagation();
                            crate::app::nuc_vault::start_nuc_line_qr(st_nuc_qr.clone(), cx);
                        })
                        .child(icon(IconKind::Cloud, 12.5, hex(0xffffff)))
                        .child(t(
                            lang,
                            "Kết nối QR LINE cho NUC (24/7)",
                            "Connect LINE QR on NUC (24/7)",
                        )),
                );
            }

            actions_row = actions_row.child(
                div()
                    .id("set-nuc-refresh")
                    .px(px(9.0))
                    .py(px(6.0))
                    .rounded(px(8.0))
                    .bg(pal.surface2)
                    .border_1()
                    .border_color(pal.border)
                    .flex()
                    .items_center()
                    .gap(px(5.0))
                    .text_size(px(11.5))
                    .text_color(pal.text)
                    .cursor_pointer()
                    .hover(move |s| s.bg(pal.surface3))
                    .on_click(move |_, _, cx| {
                        cx.stop_propagation();
                        crate::app::nuc_vault::refresh_status(st_nuc_ref.clone(), cx);
                    })
                    .child(icon(IconKind::Refresh, 12.0, pal.muted))
                    .child(if nuc_st.checking {
                        t(lang, "Đang kiểm tra…", "Checking…")
                    } else {
                        t(lang, "Kiểm tra NUC", "Check NUC")
                    }),
            );
            card = card.child(actions_row);

            if !nuc_st.line_logged_in
                && matches!(nuc_st.qr_status.as_str(), "qr" | "pin" | "error")
            {
                let mut qr_box = div()
                    .w_full()
                    .px(px(12.0))
                    .py(px(10.0))
                    .border_t_1()
                    .border_color(pal.line_soft)
                    .flex()
                    .items_center()
                    .gap(px(12.0));
                if let Some(qr_render) = qr_img_opt {
                    qr_box = qr_box.child(
                        div()
                            .size(px(148.0))
                            .p(px(6.0))
                            .rounded(px(10.0))
                            .bg(hex(0xffffff))
                            .border_1()
                            .border_color(pal.border)
                            .flex_shrink_0()
                            .child(
                                img(ImageSource::Render(qr_render))
                                    .size_full()
                                    .object_fit(ObjectFit::Contain),
                            ),
                    );
                }
                qr_box = qr_box.child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .flex()
                        .flex_col()
                        .gap(px(6.0))
                        .when(!nuc_st.qr_pin.is_empty(), |el| {
                            el.child(
                                div()
                                    .px(px(12.0))
                                    .py(px(6.0))
                                    .rounded(px(8.0))
                                    .bg(hexa(0x06c755, if pal.is_dark { 0.22 } else { 0.14 }))
                                    .border_1()
                                    .border_color(hex(0x06c755))
                                    .text_size(px(18.0))
                                    .font_weight(FontWeight::BOLD)
                                    .text_color(hex(0x06c755))
                                    .child(format!("Mã xác nhận NUC: {}", nuc_st.qr_pin)),
                            )
                        })
                        .child(
                            div()
                                .text_size(px(11.5))
                                .text_color(if nuc_st.qr_status == "error" {
                                    pal.danger
                                } else {
                                    pal.text2
                                })
                                .whitespace_normal()
                                .child(nuc_st.qr_msg.clone()),
                        )
                        .child(
                            div()
                                .id("set-nuc-cancel-qr")
                                .w(px(76.0))
                                .px(px(9.0))
                                .py(px(4.5))
                                .rounded(px(7.0))
                                .bg(pal.surface2)
                                .border_1()
                                .border_color(pal.border)
                                .text_size(px(11.0))
                                .text_color(pal.muted)
                                .text_center()
                                .cursor_pointer()
                                .hover(move |s| s.bg(pal.surface3))
                                .on_click(move |_, _, cx| {
                                    cx.stop_propagation();
                                    crate::app::nuc_vault::cancel_nuc_line_qr(
                                        st_nuc_cancel.clone(),
                                        cx,
                                    );
                                })
                                .child(t(lang, "Huỷ mã QR", "Cancel QR")),
                        ),
                );
                card = card.child(qr_box);
            }
            card
        };

        div()
            .flex()
            .flex_col()
            .gap(px(10.0))
            .child(section_title(
                t(lang, "Tài khoản & kết nối LINE", "LINE account & connection"),
                pal,
            ))
            .child(account_card)
            .child(e2ee_card)
            .child(
                div()
                    .mt(px(2.0))
                    .child(section_title(
                        t(
                            lang,
                            "Trạm lưu tin 24/7 trên Intel NUC (bắt tin thu hồi khi tắt PC)",
                            "Intel NUC 24/7 Vault (capture recalls while PC is off)",
                        ),
                        pal,
                    )),
            )
            .child(nuc_vault_card)
            .child(
                div()
                    .mt(px(2.0))
                    .child(section_title(
                        t(lang, "Thông báo & đồng bộ riêng LINE", "LINE notifications & sync"),
                        pal,
                    )),
            )
            .child(line_prefs)
            .child(
                div()
                    .mt(px(2.0))
                    .child(section_title(
                        t(lang, "Dữ liệu & tiện ích LINE", "LINE data & utilities"),
                        pal,
                    )),
            )
            .child(line_tools)
            .into_any_element()
    }

    // -----------------------------------------------------------------------
    // Tab Nền tảng 3: TELEGRAM (Sắp ra mắt — sẵn khung kiến trúc đa nền tảng)
    // -----------------------------------------------------------------------

    fn render_telegram_tab(
        &self,
        lang: Lang,
        cfg: &window_state::ShellSettings,
        pal: Palette,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let (tg_logged, tg_prof, tg_api_ok, tg_api_id, tg_dialogs_cnt, tg_folders_cnt, nuc_st) = {
            let s = self.store.read(cx);
            (
                s.tg_logged_in,
                s.tg_profile.clone(),
                s.tg_api_configured,
                s.tg_api_id,
                s.tg_dialogs.len(),
                s.tg_folders.len(),
                s.nuc_vault.clone(),
            )
        };
        let st_noti = self.store.clone();
        let st_sync = self.store.clone();
        let st_open = self.store.clone();
        let st_now = self.store.clone();
        let st_out = self.store.clone();
        let tg_dir = zalo_app::default_data_dir()
            .ok()
            .map(|d| d.join("platforms").join("telegram").display().to_string())
            .unwrap_or_else(|| "data/platforms/telegram".to_string());

        let badge_label = if tg_logged {
            t(lang, "Đang kết nối", "Connected")
        } else if tg_api_ok {
            t(lang, "Sẵn sàng đăng nhập", "Ready to sign in")
        } else {
            t(lang, "Chưa cấu hình API", "API not configured")
        };

        let api_src_lbl = match crate::app::telegram_actions::tg_core().api_source() {
            Some(telegram_app::TelegramApiSource::Embedded) => {
                t(lang, "Tích hợp sẵn DPChat", "Built-in DPChat API")
            }
            Some(telegram_app::TelegramApiSource::Nuc) => {
                t(lang, "Đồng bộ từ Trạm NUC", "Synced from NUC Vault")
            }
            Some(telegram_app::TelegramApiSource::Custom) => t(lang, "API riêng", "Custom API"),
            None => t(lang, "Chưa cấu hình", "Not configured"),
        };

        let acc_summary = if let Some(ref p) = tg_prof {
            let un = if p.username.is_empty() {
                String::new()
            } else {
                format!(" (@{})", p.username)
            };
            format!(
                "Tài khoản: {}{un} · {} hội thoại · {} thư mục · {api_src_lbl} (ID {tg_api_id})",
                p.display_name(),
                tg_dialogs_cnt,
                tg_folders_cnt,
            )
        } else if tg_api_ok {
            format!(
                "Sẵn sàng đăng nhập ngay bằng mã QR hoặc SĐT (không cần tạo API) · Nguồn: {api_src_lbl}."
            )
        } else {
            t(
                lang,
                "Kết nối trực tiếp thuần Rust (MTProto 2.0), hỗ trợ đăng nhập QR / SĐT + 2FA và giao diện tương đồng Telegram Desktop PC.",
                "Direct Pure Rust MTProto 2.0 client supporting QR / Phone + 2FA login and a Telegram Desktop PC layout.",
            )
            .to_string()
        };

        let mut action_btns = div()
            .mt(px(6.0))
            .flex()
            .flex_wrap()
            .items_center()
            .gap(px(8.0))
            .child(
                div()
                    .id("set-tg-open-workspace")
                    .px(px(11.0))
                    .py(px(6.0))
                    .rounded(px(8.0))
                    .bg(hex(0x2aabee))
                    .text_size(px(11.5))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(hex(0xffffff))
                    .cursor_pointer()
                    .hover(|s| s.opacity(0.92))
                    .on_click(move |_, _, cx| {
                        st_open.update(cx, |s, cx| {
                            s.settings_open = false;
                            cx.notify();
                        });
                        crate::app::line_actions::switch_platform(
                            st_open.clone(),
                            crate::app::store::PlatformKind::Telegram,
                            cx,
                        );
                    })
                    .child(if tg_logged {
                        t(lang, "Mở Telegram ngay", "Open Telegram")
                    } else {
                        t(lang, "Đăng nhập Telegram", "Sign in to Telegram")
                    }),
            );

        if tg_logged {
            action_btns = action_btns
                .child(
                    div()
                        .id("set-tg-sync-now")
                        .px(px(10.0))
                        .py(px(6.0))
                        .rounded(px(8.0))
                        .bg(pal.surface2)
                        .border_1()
                        .border_color(pal.border)
                        .text_size(px(11.5))
                        .text_color(pal.text)
                        .cursor_pointer()
                        .hover(move |s| s.bg(pal.surface3))
                        .on_click(move |_, _, cx| {
                            crate::app::telegram_actions::sync_dialogs_and_folders(
                                st_now.clone(),
                                cx,
                            );
                        })
                        .child(t(lang, "Đồng bộ ngay", "Sync now")),
                )
                .child(
                    div()
                        .id("set-tg-logout")
                        .px(px(10.0))
                        .py(px(6.0))
                        .rounded(px(8.0))
                        .bg(pal.surface2)
                        .border_1()
                        .border_color(pal.border)
                        .text_size(px(11.5))
                        .text_color(pal.danger)
                        .cursor_pointer()
                        .hover(move |s| s.bg(pal.surface3))
                        .on_click(move |_, _, cx| {
                            crate::app::telegram_actions::logout(st_out.clone(), cx);
                        })
                        .child(t(lang, "Đăng xuất Telegram", "Sign out")),
                );
        }

        let hero = div()
            .w_full()
            .p(px(14.0))
            .rounded(px(12.0))
            .bg(hexa(0x2aabee, if pal.is_dark { 0.12 } else { 0.08 }))
            .border_1()
            .border_color(hexa(0x2aabee, 0.34))
            .flex()
            .items_start()
            .gap(px(12.0))
            .child(
                div()
                    .size(px(40.0))
                    .rounded(px(11.0))
                    .bg(hex(0x2aabee))
                    .flex()
                    .items_center()
                    .justify_center()
                    .flex_shrink_0()
                    .child(icon(IconKind::Send, 19.0, hex(0xffffff))),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap(px(4.0))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(8.0))
                            .child(
                                div()
                                    .text_size(px(14.0))
                                    .font_weight(FontWeight::BOLD)
                                    .text_color(pal.text)
                                    .child("Telegram Desktop"),
                            )
                            .child(
                                div()
                                    .px(px(7.0))
                                    .py(px(2.0))
                                    .rounded(px(999.0))
                                    .bg(hexa(0x2aabee, if pal.is_dark { 0.24 } else { 0.18 }))
                                    .text_size(px(10.5))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(hex(0x2aabee))
                                    .child(badge_label),
                            ),
                    )
                    .child(
                        div()
                            .text_size(px(12.0))
                            .text_color(pal.text2)
                            .whitespace_normal()
                            .child(acc_summary),
                    )
                    .child(action_btns),
            );

        let pre_prefs = div()
            .w_full()
            .rounded(px(12.0))
            .bg(pal.surface)
            .border_1()
            .border_color(pal.border)
            .overflow_hidden()
            .flex()
            .flex_col()
            .child(grouped_toggle_row(
                "set-tg-notifications",
                IconKind::Bell,
                t(lang, "Thông báo tin nhắn Telegram", "Telegram notifications"),
                t(
                    lang,
                    "Hiển thị thông báo hệ thống khi có tin nhắn Telegram mới",
                    "Show desktop notifications for new Telegram messages",
                ),
                cfg.telegram_notifications,
                !cfg.notifications,
                false,
                pal,
                move |v, window, cx| {
                    apply_shell_patch(
                        &st_noti,
                        json!({ "telegram_notifications": v }),
                        Some(window),
                        cx,
                    );
                },
            ))
            .child(grouped_toggle_row(
                "set-tg-auto-sync",
                IconKind::Sync,
                t(
                    lang,
                    "Tự động đồng bộ ngầm Telegram khi mở DPChat",
                    "Auto-sync Telegram silently on startup",
                ),
                t(
                    lang,
                    "Tự đồng bộ Thư mục và Hội thoại Telegram ở nền qua SyncPlatform::Telegram",
                    "Silently refreshes Telegram folders and dialogs on startup",
                ),
                cfg.telegram_auto_sync,
                !cfg.auto_sync_on_startup,
                true,
                pal,
                move |v, window, cx| {
                    apply_shell_patch(
                        &st_sync,
                        json!({ "telegram_auto_sync": v }),
                        Some(window),
                        cx,
                    );
                },
            ));

        let nuc_tg_card = {
            let st_nuc_toggle = self.store.clone();
            let st_nuc_ref = self.store.clone();
            let st_nuc_qr = self.store.clone();
            let st_nuc_cancel = self.store.clone();
            let st_nuc_pull = self.store.clone();
            let st_nuc_logout = self.store.clone();
            let st_nuc_2fa = self.store.clone();
            let twofa_inp = self.tg_nuc_2fa_input.clone();

            let qr_img_opt =
                if !nuc_st.tg_qr_png_b64.trim().is_empty() && !nuc_st.tg_logged_in {
                    let src = format!("data:image/png;base64,{}", nuc_st.tg_qr_png_b64.trim());
                    let (tx, rx) = tokio::sync::oneshot::channel::<String>();
                    if let Some(hit) = media_cache::request_image(src, 0, 0, move |k| {
                        let _ = tx.send(k);
                    }) {
                        Some(hit)
                    } else {
                        let weak = self.store.downgrade();
                        cx.spawn(async move |_, cx: &mut AsyncApp| {
                            if rx.await.is_ok() {
                                let _ = cx.update(|cx| {
                                    if let Some(st) = weak.upgrade() {
                                        st.update(cx, |_, cx| cx.notify());
                                    }
                                });
                            }
                        })
                        .detach();
                        None
                    }
                } else {
                    None
                };

            let nuc_desc = if nuc_st.online {
                if nuc_st.tg_logged_in {
                    format!(
                        "Đang trực 24/7: {} · {} tin bị xoá/sửa đã bảo toàn",
                        if nuc_st.tg_name.is_empty() {
                            "Telegram"
                        } else {
                            nuc_st.tg_name.as_str()
                        },
                        nuc_st.tg_deleted_count
                    )
                } else if nuc_st.tg_vault_ready {
                    format!(
                        "NUC đang trực tuyến ({}) · Chưa liên kết phiên Telegram 24/7 trên NUC",
                        cfg.nuc_vault_url
                    )
                } else {
                    "NUC chưa nâng cấp module Telegram Anti-Delete — hãy cập nhật dpchat-vault trên NUC".into()
                }
            } else if !nuc_st.last_error.is_empty() {
                nuc_st.last_error.clone()
            } else {
                format!(
                    "Chưa kiểm tra kết nối ({}) · Bấm Kiểm tra NUC để kết nối Trạm 24/7",
                    cfg.nuc_vault_url
                )
            };

            let mut card = div()
                .w_full()
                .rounded(px(12.0))
                .bg(pal.surface)
                .border_1()
                .border_color(if nuc_st.online && nuc_st.tg_logged_in {
                    hexa(0x2aabee, if pal.is_dark { 0.36 } else { 0.30 })
                } else {
                    pal.border
                })
                .overflow_hidden()
                .flex()
                .flex_col()
                .child(grouped_toggle_row(
                    "set-nuc-tg-vault-enabled",
                    IconKind::Cloud,
                    t(
                        lang,
                        "Trạm lưu tin 24/7 trên Intel NUC (Telegram Anti-Delete khi tắt PC)",
                        "Intel NUC 24/7 Message Vault (Telegram Anti-Delete while PC is off)",
                    ),
                    nuc_desc,
                    cfg.nuc_vault_enabled,
                    false,
                    false,
                    pal,
                    move |v, window, cx| {
                        apply_shell_patch(
                            &st_nuc_toggle,
                            json!({ "nuc_vault_enabled": v }),
                            Some(window),
                            cx,
                        );
                    },
                ));

            let mut actions_row = div()
                .w_full()
                .px(px(12.0))
                .py(px(9.0))
                .border_t_1()
                .border_color(pal.line_soft)
                .flex()
                .flex_wrap()
                .items_center()
                .gap(px(8.0));

            if nuc_st.online && nuc_st.tg_logged_in {
                actions_row = actions_row
                    .child(
                        div()
                            .id("set-nuc-tg-pull-now")
                            .px(px(10.0))
                            .py(px(6.0))
                            .rounded(px(8.0))
                            .bg(hex(0x2aabee))
                            .flex()
                            .items_center()
                            .gap(px(5.0))
                            .text_size(px(11.5))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(hex(0xffffff))
                            .cursor_pointer()
                            .hover(|s| s.opacity(0.9))
                            .on_click(move |_, _, cx| {
                                cx.stop_propagation();
                                crate::app::nuc_vault::pull_tg_deleted_now(st_nuc_pull.clone(), cx);
                            })
                            .child(icon(IconKind::Download, 12.5, hex(0xffffff)))
                            .child(if nuc_st.tg_pulling {
                                t(lang, "Đang kéo từ NUC…", "Pulling…")
                            } else {
                                t(lang, "Kéo tin bị xoá từ NUC ngay", "Pull deleted from NUC")
                            }),
                    )
                    .child(
                        div()
                            .id("set-nuc-tg-logout")
                            .px(px(9.0))
                            .py(px(6.0))
                            .rounded(px(8.0))
                            .bg(pal.surface2)
                            .border_1()
                            .border_color(pal.border)
                            .text_size(px(11.5))
                            .text_color(pal.danger)
                            .cursor_pointer()
                            .hover(move |s| s.bg(pal.surface3))
                            .on_click(move |_, _, cx| {
                                cx.stop_propagation();
                                crate::app::nuc_vault::logout_nuc_tg(st_nuc_logout.clone(), cx);
                            })
                            .child(t(lang, "Ngắt Telegram trên NUC", "Disconnect NUC Telegram")),
                    );
            } else {
                actions_row = actions_row.child(
                    div()
                        .id("set-nuc-tg-start-qr")
                        .px(px(10.0))
                        .py(px(6.0))
                        .rounded(px(8.0))
                        .bg(hex(0x2aabee))
                        .flex()
                        .items_center()
                        .gap(px(5.0))
                        .text_size(px(11.5))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(hex(0xffffff))
                        .cursor_pointer()
                        .hover(|s| s.opacity(0.9))
                        .on_click(move |_, _, cx| {
                            cx.stop_propagation();
                            crate::app::nuc_vault::start_nuc_tg_qr(st_nuc_qr.clone(), cx);
                        })
                        .child(icon(IconKind::Cloud, 12.5, hex(0xffffff)))
                        .child(t(
                            lang,
                            "Kết nối QR Telegram cho NUC (24/7)",
                            "Connect Telegram QR on NUC (24/7)",
                        )),
                );
            }

            if nuc_st.tg_api_configured {
                let st_nuc_api = self.store.clone();
                actions_row = actions_row.child(
                    div()
                        .id("set-nuc-tg-sync-api")
                        .px(px(9.0))
                        .py(px(6.0))
                        .rounded(px(8.0))
                        .bg(pal.surface2)
                        .border_1()
                        .border_color(pal.border)
                        .flex()
                        .items_center()
                        .gap(px(5.0))
                        .text_size(px(11.5))
                        .text_color(pal.text)
                        .cursor_pointer()
                        .hover(move |s| s.bg(pal.surface3))
                        .on_click(move |_, _, cx| {
                            cx.stop_propagation();
                            crate::app::nuc_vault::sync_tg_api_from_nuc_now(st_nuc_api.clone(), cx);
                        })
                        .child(icon(IconKind::Sync, 12.0, pal.accent_fg))
                        .child(t(lang, "Đồng bộ API từ NUC", "Sync API from NUC")),
                );
            }

            actions_row = actions_row.child(
                div()
                    .id("set-nuc-tg-refresh")
                    .px(px(9.0))
                    .py(px(6.0))
                    .rounded(px(8.0))
                    .bg(pal.surface2)
                    .border_1()
                    .border_color(pal.border)
                    .flex()
                    .items_center()
                    .gap(px(5.0))
                    .text_size(px(11.5))
                    .text_color(pal.text)
                    .cursor_pointer()
                    .hover(move |s| s.bg(pal.surface3))
                    .on_click(move |_, _, cx| {
                        cx.stop_propagation();
                        crate::app::nuc_vault::refresh_status(st_nuc_ref.clone(), cx);
                    })
                    .child(icon(IconKind::Refresh, 12.0, pal.muted))
                    .child(if nuc_st.checking {
                        t(lang, "Đang kiểm tra…", "Checking…")
                    } else {
                        t(lang, "Kiểm tra NUC", "Check NUC")
                    }),
            );
            card = card.child(actions_row);

            if !nuc_st.tg_logged_in
                && matches!(nuc_st.tg_qr_status.as_str(), "qr" | "2fa" | "error")
            {
                let mut qr_box = div()
                    .w_full()
                    .px(px(12.0))
                    .py(px(10.0))
                    .border_t_1()
                    .border_color(pal.line_soft)
                    .flex()
                    .items_center()
                    .gap(px(12.0));
                if let Some(qr_render) = qr_img_opt {
                    qr_box = qr_box.child(
                        div()
                            .size(px(148.0))
                            .p(px(6.0))
                            .rounded(px(10.0))
                            .bg(hex(0xffffff))
                            .border_1()
                            .border_color(pal.border)
                            .flex_shrink_0()
                            .child(
                                img(ImageSource::Render(qr_render))
                                    .size_full()
                                    .object_fit(ObjectFit::Contain),
                            ),
                    );
                }
                let mut right_col = div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap(px(6.0))
                    .child(
                        div()
                            .text_size(px(11.5))
                            .text_color(if nuc_st.tg_qr_status == "error" {
                                pal.danger
                            } else {
                                pal.text2
                            })
                            .whitespace_normal()
                            .child(nuc_st.tg_qr_msg.clone()),
                    );
                if nuc_st.tg_qr_status == "2fa" {
                    right_col = right_col
                        .child(Input::new(&self.tg_nuc_2fa_input))
                        .child(
                            div()
                                .id("set-nuc-tg-2fa-submit")
                                .w(px(164.0))
                                .px(px(10.0))
                                .py(px(5.5))
                                .rounded(px(8.0))
                                .bg(hex(0x2aabee))
                                .text_size(px(11.5))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(hex(0xffffff))
                                .text_center()
                                .cursor_pointer()
                                .on_click(move |_, _, cx| {
                                    cx.stop_propagation();
                                    let pwd = twofa_inp.read(cx).value().to_string();
                                    crate::app::nuc_vault::submit_nuc_tg_2fa(
                                        st_nuc_2fa.clone(),
                                        pwd,
                                        cx,
                                    );
                                })
                                .child("Xác nhận 2FA trên NUC"),
                        );
                }
                right_col = right_col.child(
                    div()
                        .id("set-nuc-tg-cancel-qr")
                        .w(px(76.0))
                        .px(px(9.0))
                        .py(px(4.5))
                        .rounded(px(7.0))
                        .bg(pal.surface2)
                        .border_1()
                        .border_color(pal.border)
                        .text_size(px(11.0))
                        .text_color(pal.muted)
                        .text_center()
                        .cursor_pointer()
                        .hover(move |s| s.bg(pal.surface3))
                        .on_click(move |_, _, cx| {
                            cx.stop_propagation();
                            crate::app::nuc_vault::cancel_nuc_tg_qr(st_nuc_cancel.clone(), cx);
                        })
                        .child(t(lang, "Huỷ QR", "Cancel")),
                );
                qr_box = qr_box.child(right_col);
                card = card.child(qr_box);
            }
            card
        };

        let ready_card = div()
            .w_full()
            .p(px(12.0))
            .rounded(px(12.0))
            .bg(pal.surface)
            .border_1()
            .border_color(pal.border)
            .flex()
            .flex_col()
            .gap(px(6.0))
            .child(
                div()
                    .text_size(px(12.0))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(pal.text)
                    .child(t(
                        lang,
                        "Lưu trữ & kết nối Telegram (Thuần Rust MTProto 2.0)",
                        "Telegram storage & MTProto 2.0 connection",
                    )),
            )
            .child(
                div()
                    .text_size(px(11.5))
                    .text_color(pal.muted)
                    .child(format!("• Thư mục dữ liệu Portable: {tg_dir}")),
            )
            .child(
                div()
                    .text_size(px(11.5))
                    .text_color(pal.muted)
                    .child("• Hỗ trợ đầy đủ: Thư mục chat, Menu chuột phải, Emoji, Ảnh/Tệp/Chụp màn hình, Tìm nội dung (Ctrl+F), Dịch tự động và Trạm lưu tin 24/7 trên Intel NUC."),
            );

        div()
            .flex_col()
            .flex()
            .gap(px(10.0))
            .child(hero)
            .child(section_title(
                t(lang, "Trạm lưu tin 24/7 (Intel NUC)", "24/7 Message Vault (Intel NUC)"),
                pal,
            ))
            .child(nuc_tg_card)
            .child(section_title(
                t(lang, "Tuỳ chọn Telegram", "Telegram preferences"),
                pal,
            ))
            .child(pre_prefs)
            .child(ready_card)
            .into_any_element()
    }

    // -----------------------------------------------------------------------
    // Tab 2: Riêng tư (Privacy)
    // -----------------------------------------------------------------------

    fn render_privacy_tab(
        &self,
        lang: Lang,
        cfg: &window_state::ShellSettings,
        _hidden_pin_count: usize,
        pal: Palette,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let count = cfg.privacy_count();
        let status_text = if count > 0 {
            if lang.is_en() {
                format!("{count}/3 privacy shields active across all conversations")
            } else {
                format!("Đang bật {count}/3 lớp bảo vệ riêng tư trên toàn bộ cuộc trò chuyện")
            }
        } else {
            t(
                lang,
                "Chế độ mặc định — các trạng thái Đang nhập / Đã nhận / Đã xem được gửi bình thường",
                "Default mode — Typing / Delivered / Seen statuses are sent normally",
            )
            .to_string()
        };

        let st_typing = self.store.clone();
        let st_deliv = self.store.clone();
        let st_seen = self.store.clone();

        div()
            .flex()
            .flex_col()
            .gap(px(9.0))
            .child(section_title(
                t(
                    lang,
                    "Riêng tư Zalo (trạng thái hoạt động)",
                    "Zalo privacy (activity shields)",
                ),
                pal,
            ))
            .child(toggle_row(
                "set-hide-typing",
                IconKind::Chat,
                t(lang, "Ẩn trạng thái đang soạn tin", "Hide typing indicator"),
                t(
                    lang,
                    "Người bên kia sẽ không thấy hiệu ứng \"Đang nhập…\" khi bạn gõ phím",
                    "Others won't see \"Typing…\" while you compose a message",
                ),
                cfg.hide_typing,
                false,
                pal,
                move |v, window, cx| {
                    apply_shell_patch(&st_typing, json!({ "hide_typing": v }), Some(window), cx);
                },
            ))
            .child(toggle_row(
                "set-hide-delivered",
                IconKind::Check,
                t(lang, "Ẩn trạng thái đã nhận tin", "Hide delivered receipts"),
                t(
                    lang,
                    "Chặn gửi tín hiệu \"Đã nhận\" tự động về máy của người gửi",
                    "Block automatic \"Delivered\" receipts from being sent",
                ),
                cfg.hide_delivered,
                false,
                pal,
                move |v, window, cx| {
                    apply_shell_patch(
                        &st_deliv,
                        json!({ "hide_delivered": v }),
                        Some(window),
                        cx,
                    );
                },
            ))
            .child(toggle_row(
                "set-hide-seen",
                IconKind::EyeOff,
                t(lang, "Ẩn trạng thái đã xem", "Hide read receipts"),
                t(
                    lang,
                    "Đọc tin nhắn thoải mái mà không hiển thị \"Đã xem\" cho đối phương",
                    "Read messages freely without sending \"Seen\" receipts",
                ),
                cfg.hide_seen,
                false,
                pal,
                move |v, window, cx| {
                    apply_shell_patch(&st_seen, json!({ "hide_seen": v }), Some(window), cx);
                },
            ))
            // Info note (matches .za-info-note)
            .child(
                div()
                    .w_full()
                    .overflow_hidden()
                    .px(px(12.0))
                    .py(px(9.0))
                    .rounded(px(10.0))
                    .bg(hexa(pal.accent_rgb, if pal.is_dark { 0.07 } else { 0.06 }))
                    .border_1()
                    .border_color(hexa(pal.accent_rgb, 0.20))
                    .flex()
                    .items_start()
                    .gap(px(8.0))
                    .child(
                        div()
                            .mt(px(1.0))
                            .flex_shrink_0()
                            .child(icon(IconKind::Info, 15.0, pal.accent_fg)),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .whitespace_normal()
                            .text_size(px(11.5))
                            .text_color(pal.text2)
                            .child(t(
                                lang,
                                "Các tuỳ chọn trên chỉ áp dụng cục bộ trong DPChat trên máy tính, không đổi cài đặt Zalo điện thoại.",
                                "The shields above apply locally inside DPChat on desktop without modifying your Zalo mobile settings.",
                            )),
                    ),
            )
            // Cài đặt đồng bộ trạng thái Đã xem trên tài khoản (mặc định bật, lưu local)
            .child({
                let view_toggle = cx.entity();
                let acct_seen_on = self.account_display_seen.unwrap_or(cfg.account_display_seen);
                toggle_row(
                    "set-account-display-seen",
                    IconKind::CheckDouble,
                    t(lang, "Hiển thị trạng thái \"Đã xem\"", "Show \"Seen\" status"),
                    t(
                        lang,
                        "Để đồng bộ trạng thái đã xem với đối phương",
                        "Sync read status with the other person",
                    ),
                    acct_seen_on,
                    self.account_seen_saving,
                    pal,
                    move |v, _window, cx| {
                        view_toggle.update(cx, |this, cx| {
                            this.toggle_account_display_seen(v, cx);
                        });
                    },
                )
            })
            // Privacy status strip (matches .za-status-strip)
            .child(
                div()
                    .w_full()
                    .overflow_hidden()
                    .px(px(13.0))
                    .py(px(10.0))
                    .rounded(px(11.0))
                    .bg(if count > 0 {
                        hexa(0x22c55e, if pal.is_dark { 0.11 } else { 0.10 })
                    } else {
                        pal.surface
                    })
                    .border_1()
                    .border_color(if count > 0 {
                        hexa(0x22c55e, 0.30)
                    } else {
                        pal.border
                    })
                    .flex()
                    .items_center()
                    .gap(px(9.0))
                    .child(
                        div()
                            .size(px(8.0))
                            .rounded_full()
                            .bg(if count > 0 { pal.green } else { pal.faint })
                            .flex_shrink_0(),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .whitespace_normal()
                            .text_size(px(12.0))
                            .text_color(if count > 0 { pal.green } else { pal.muted })
                            .child(status_text),
                    ),
            )
            .into_any_element()
    }

    // -----------------------------------------------------------------------
    // Tab 3: Âm thanh (Sound)
    // -----------------------------------------------------------------------

    fn render_sound_tab(
        &self,
        lang: Lang,
        cfg: &window_state::ShellSettings,
        pal: Palette,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let dir = sound::sounds_dir();
        let entries = sound::list_dir_names(&dir);
        let mut ringtones = sound::list_by_prefix(&entries, "ringtone-");
        ringtones.insert(
            0,
            sound::SoundItem {
                file: String::new(),
                name: t(lang, "Mặc định (Marimba)", "Default (Marimba)").into(),
            },
        );
        let mut notis: Vec<sound::SoundItem> = sound::list_by_prefix(&entries, "noti-")
            .into_iter()
            .filter(|i| i.file != sound::PLACEHOLDER_FILE)
            .collect();
        if notis.is_empty() {
            notis.push(sound::SoundItem {
                file: sound::PLACEHOLDER_FILE.to_string(),
                name: t(lang, "Mặc định (Ding)", "Default (Ding)").into(),
            });
        }
        let ring_count = ringtones.len();
        let noti_count = notis.len();
        let sub = self.sound_sub;
        let list = if sub == 0 { ringtones } else { notis };
        let current_file = if sub == 0 {
            cfg.ringtone.clone()
        } else {
            cfg.noti_sound.clone()
        };

        let on_sub0 = cx.listener(|this, _, _, cx| {
            sound::stop_preview();
            this.playing_file = None;
            this.sound_sub = 0;
            cx.notify();
        });
        let on_sub1 = cx.listener(|this, _, _, cx| {
            sound::stop_preview();
            this.playing_file = None;
            this.sound_sub = 1;
            cx.notify();
        });

        let mut list_col = div().w_full().flex().flex_col().gap(px(6.0));
        for (idx, item) in list.into_iter().enumerate() {
            let is_selected = current_file == item.file;
            let preview_file = if item.file.is_empty() {
                "ringtone-marimba.mp3".to_string()
            } else {
                item.file.clone()
            };
            let preview_key = format!("{sub}:{preview_file}");
            let is_playing = self.playing_file.as_deref() == Some(preview_key.as_str());
            let path = dir.join(&preview_file);
            let file_val = item.file.clone();
            let key_name = if sub == 0 { "ringtone" } else { "noti_sound" };
            let st_pick = self.store.clone();

            let on_play = cx.listener(move |this, _, _, cx| {
                this.toggle_sound_preview(preview_key.clone(), path.clone(), cx);
            });

            let (row_bg, row_border) = if is_playing {
                (pal.accent_soft, hexa(pal.accent_rgb, 0.45))
            } else if is_selected {
                (
                    hexa(0x22c55e, if pal.is_dark { 0.08 } else { 0.06 }),
                    hexa(0x22c55e, 0.34),
                )
            } else {
                (pal.surface, pal.border)
            };

            let right_el: AnyElement = if is_selected {
                div()
                    .px(px(10.0))
                    .py(px(4.0))
                    .rounded_full()
                    .bg(hexa(0x22c55e, if pal.is_dark { 0.16 } else { 0.12 }))
                    .border_1()
                    .border_color(hexa(0x22c55e, 0.34))
                    .flex()
                    .items_center()
                    .gap(px(4.0))
                    .text_size(px(11.5))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(pal.green)
                    .child(icon(IconKind::Check, 11.5, pal.green))
                    .child(t(lang, "Đang dùng", "In use"))
                    .into_any_element()
            } else {
                div()
                    .id(ElementId::Name(SharedString::from(format!(
                        "set-snd-pick-{sub}-{idx}"
                    ))))
                    .px(px(12.0))
                    .py(px(4.0))
                    .rounded_full()
                    .bg(pal.surface2)
                    .border_1()
                    .border_color(pal.border)
                    .text_size(px(11.5))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(pal.text2)
                    .cursor_pointer()
                    .hover(move |s| s.bg(pal.accent_soft).text_color(pal.accent_fg))
                    .on_click(move |_, window, cx| {
                        cx.stop_propagation();
                        apply_shell_patch(
                            &st_pick,
                            json!({ key_name: &file_val }),
                            Some(window),
                            cx,
                        );
                    })
                    .child(t(lang, "Chọn", "Select"))
                    .into_any_element()
            };

            let mut row = div()
                .w_full()
                .px(px(11.0))
                .py(px(8.0))
                .rounded(px(11.0))
                .bg(row_bg)
                .border_1()
                .border_color(row_border)
                .flex()
                .items_center()
                .gap(px(10.0))
                .child(
                    div()
                        .id(ElementId::Name(SharedString::from(format!(
                            "set-snd-play-{sub}-{idx}"
                        ))))
                        .size(px(28.0))
                        .rounded_full()
                        .bg(if is_playing { pal.accent } else { pal.surface2 })
                        .border_1()
                        .border_color(if is_playing { pal.accent2 } else { pal.border })
                        .flex()
                        .items_center()
                        .justify_center()
                        .flex_shrink_0()
                        .cursor_pointer()
                        .hover(move |s| {
                            s.bg(if is_playing {
                                pal.accent2
                            } else {
                                pal.accent_soft
                            })
                        })
                        .on_click(on_play)
                        .child(icon(
                            if is_playing {
                                IconKind::Pause
                            } else {
                                IconKind::Play
                            },
                            12.0,
                            if is_playing {
                                pal.accent_ink
                            } else {
                                pal.text2
                            },
                        )),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w(px(0.0))
                        .text_size(px(13.0))
                        .font_weight(if is_selected {
                            FontWeight::SEMIBOLD
                        } else {
                            FontWeight::MEDIUM
                        })
                        .text_color(pal.text)
                        .truncate()
                        .child(item.name),
                );

            if is_playing {
                row = row.child(
                    div()
                        .flex()
                        .items_end()
                        .gap(px(2.0))
                        .h(px(14.0))
                        .px(px(3.0))
                        .child(div().w(px(3.0)).h(px(7.0)).rounded(px(2.0)).bg(pal.accent2))
                        .child(div().w(px(3.0)).h(px(14.0)).rounded(px(2.0)).bg(pal.accent2))
                        .child(div().w(px(3.0)).h(px(10.0)).rounded(px(2.0)).bg(pal.accent2))
                        .child(div().w(px(3.0)).h(px(12.0)).rounded(px(2.0)).bg(pal.accent2)),
                );
            }

            list_col = list_col.child(row.child(right_el));
        }

        let st_sound_master = self.store.clone();
        div()
            .flex()
            .flex_col()
            .gap(px(10.0))
            .child(toggle_row(
                "set-sound-master",
                IconKind::Volume,
                t(
                    lang,
                    "Bật âm báo tin nhắn & nhạc chuông cuộc gọi",
                    "Enable message alerts & call ringtones",
                ),
                t(
                    lang,
                    "Phát âm thanh khi có tin nhắn mới hoặc cuộc gọi đến",
                    "Play audio for incoming messages and calls",
                ),
                cfg.sound,
                false,
                pal,
                move |v, window, cx| {
                    apply_shell_patch(&st_sound_master, json!({ "sound": v }), Some(window), cx);
                },
            ))
            // 2 sub-tabs: Nhạc chuông / Thông báo
            .child(
                div()
                    .w_full()
                    .flex()
                    .items_center()
                    .gap(px(8.0))
                    .child(
                        div()
                            .id("set-snd-sub-ring")
                            .flex_1()
                            .px(px(10.0))
                            .py(px(8.0))
                            .rounded(px(10.0))
                            .bg(if sub == 0 { pal.accent_soft } else { pal.surface })
                            .border_1()
                            .border_color(if sub == 0 {
                                hexa(pal.accent_rgb, 0.45)
                            } else {
                                pal.border
                            })
                            .flex()
                            .items_center()
                            .justify_center()
                            .gap(px(6.0))
                            .cursor_pointer()
                            .hover(move |s| {
                                if sub == 0 {
                                    s
                                } else {
                                    s.bg(pal.surface2)
                                }
                            })
                            .on_click(on_sub0)
                            .child(icon(
                                IconKind::Phone,
                                14.0,
                                if sub == 0 { pal.accent_fg } else { pal.muted },
                            ))
                            .child(
                                div()
                                    .text_size(px(12.5))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(if sub == 0 { pal.accent_fg } else { pal.text2 })
                                    .child(t(lang, "Nhạc chuông", "Ringtones")),
                            )
                            .child(pill_badge(
                                ring_count.to_string(),
                                if sub == 0 {
                                    hexa(pal.accent_rgb, 0.22)
                                } else {
                                    pal.surface3
                                },
                                if sub == 0 { pal.accent_fg } else { pal.muted },
                            )),
                    )
                    .child(
                        div()
                            .id("set-snd-sub-noti")
                            .flex_1()
                            .px(px(10.0))
                            .py(px(8.0))
                            .rounded(px(10.0))
                            .bg(if sub == 1 { pal.accent_soft } else { pal.surface })
                            .border_1()
                            .border_color(if sub == 1 {
                                hexa(pal.accent_rgb, 0.45)
                            } else {
                                pal.border
                            })
                            .flex()
                            .items_center()
                            .justify_center()
                            .gap(px(6.0))
                            .cursor_pointer()
                            .hover(move |s| {
                                if sub == 1 {
                                    s
                                } else {
                                    s.bg(pal.surface2)
                                }
                            })
                            .on_click(on_sub1)
                            .child(icon(
                                IconKind::Bell,
                                14.0,
                                if sub == 1 { pal.accent_fg } else { pal.muted },
                            ))
                            .child(
                                div()
                                    .text_size(px(12.5))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(if sub == 1 { pal.accent_fg } else { pal.text2 })
                                    .child(t(lang, "Thông báo", "Notifications")),
                            )
                            .child(pill_badge(
                                noti_count.to_string(),
                                if sub == 1 {
                                    hexa(pal.accent_rgb, 0.22)
                                } else {
                                    pal.surface3
                                },
                                if sub == 1 { pal.accent_fg } else { pal.muted },
                            )),
                    ),
            )
            .child(list_col)
            .into_any_element()
    }

    // -----------------------------------------------------------------------
    // Tab 4: Phản hồi nhanh (Quick reply)
    // -----------------------------------------------------------------------

    fn render_quick_reply_tab(
        &self,
        lang: Lang,
        cfg: &window_state::ShellSettings,
        pal: Palette,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let replies = cfg.quick_replies.clone();
        let count = replies.len();
        let head_label = if lang.is_en() {
            format!("Quick reply templates ({count}/5) — click to edit")
        } else {
            format!("Câu trả lời mẫu ({count}/5) — nhấn để sửa")
        };

        let st_toggle = self.store.clone();
        let st_reset = self.store.clone();
        let on_add = cx.listener(|this, _, window, cx| {
            this.add_quick_reply(window, cx);
        });

        let mut list_col = div().w_full().flex().flex_col().gap(px(7.0));
        if replies.is_empty() {
            list_col = list_col.child(
                div()
                    .w_full()
                    .p(px(12.0))
                    .rounded(px(11.0))
                    .bg(pal.surface)
                    .border_1()
                    .border_color(pal.border)
                    .text_size(px(12.0))
                    .text_color(pal.muted)
                    .child(t(
                        lang,
                        "Chưa có câu trả lời mẫu — thêm bên dưới hoặc bấm Khôi phục mẫu.",
                        "No quick replies yet — add one below or click Reset defaults.",
                    )),
            );
        } else {
            for (idx, item) in replies.iter().enumerate() {
                let is_editing = self.editing_qr_idx == Some(idx);
                let st_del = self.store.clone();

                let num_badge = div()
                    .size(px(22.0))
                    .rounded(px(7.0))
                    .bg(pal.surface3)
                    .flex()
                    .items_center()
                    .justify_center()
                    .flex_shrink_0()
                    .text_size(px(11.0))
                    .font_weight(FontWeight::BOLD)
                    .text_color(pal.muted)
                    .child(format!("{}", idx + 1));

                if is_editing {
                    let on_save = cx.listener(|this, _, window, cx| {
                        this.commit_edit_quick_reply(window, cx);
                    });
                    let on_cancel = cx.listener(|this, _, _, cx| {
                        this.cancel_edit_quick_reply(cx);
                    });
                    list_col = list_col.child(
                        div()
                            .w_full()
                            .px(px(10.0))
                            .py(px(6.0))
                            .rounded(px(11.0))
                            .bg(pal.accent_soft)
                            .border_1()
                            .border_color(hexa(pal.accent_rgb, 0.55))
                            .flex()
                            .items_center()
                            .gap(px(8.0))
                            .child(num_badge)
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .child(Input::new(&self.qr_edit_input).small().w_full()),
                            )
                            .child(
                                div()
                                    .id(ElementId::Name(SharedString::from(format!(
                                        "set-qr-save-{idx}"
                                    ))))
                                    .size(px(28.0))
                                    .rounded(px(7.0))
                                    .bg(pal.accent)
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .cursor_pointer()
                                    .hover(move |s| s.bg(pal.accent2))
                                    .on_click(on_save)
                                    .child(icon(IconKind::Check, 14.0, pal.accent_ink)),
                            )
                            .child(
                                div()
                                    .id(ElementId::Name(SharedString::from(format!(
                                        "set-qr-cancel-{idx}"
                                    ))))
                                    .size(px(28.0))
                                    .rounded(px(7.0))
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .cursor_pointer()
                                    .hover(move |s| s.bg(pal.surface3))
                                    .on_click(on_cancel)
                                    .child(icon(IconKind::Close, 14.0, pal.muted)),
                            ),
                    );
                } else {
                    let cur_for_edit = item.clone();
                    let cur_for_btn = item.clone();
                    let on_start_edit_text = cx.listener(move |this, _, window, cx| {
                        this.start_edit_quick_reply(idx, cur_for_edit.clone(), window, cx);
                    });
                    let on_start_edit_btn = cx.listener(move |this, _, window, cx| {
                        this.start_edit_quick_reply(idx, cur_for_btn.clone(), window, cx);
                    });
                    let on_del = cx.listener(move |this, _, window, cx| {
                        cx.stop_propagation();
                        if this.editing_qr_idx == Some(idx) {
                            this.editing_qr_idx = None;
                        }
                        let mut next = st_del.read(cx).shell_settings.quick_replies.clone();
                        if idx < next.len() {
                            next.remove(idx);
                            apply_shell_patch(
                                &st_del,
                                json!({ "quick_replies": next }),
                                Some(window),
                                cx,
                            );
                        }
                    });

                    list_col = list_col.child(
                        div()
                            .w_full()
                            .px(px(10.0))
                            .py(px(7.0))
                            .rounded(px(11.0))
                            .bg(pal.surface)
                            .border_1()
                            .border_color(pal.border)
                            .flex()
                            .items_center()
                            .gap(px(8.0))
                            .child(num_badge)
                            .child(
                                div()
                                    .id(ElementId::Name(SharedString::from(format!(
                                        "set-qr-text-{idx}"
                                    ))))
                                    .flex_1()
                                    .min_w(px(0.0))
                                    .px(px(6.0))
                                    .py(px(4.0))
                                    .rounded(px(7.0))
                                    .text_size(px(12.5))
                                    .text_color(pal.text)
                                    .cursor_pointer()
                                    .hover(move |s| s.bg(pal.surface2))
                                    .on_click(on_start_edit_text)
                                    .child(item.clone()),
                            )
                            .child(
                                div()
                                    .id(ElementId::Name(SharedString::from(format!(
                                        "set-qr-edit-{idx}"
                                    ))))
                                    .size(px(28.0))
                                    .rounded(px(7.0))
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .cursor_pointer()
                                    .hover(move |s| s.bg(pal.accent_soft))
                                    .on_click(on_start_edit_btn)
                                    .child(icon(IconKind::Edit, 13.5, pal.accent_fg)),
                            )
                            .child(
                                div()
                                    .id(ElementId::Name(SharedString::from(format!(
                                        "set-qr-del-{idx}"
                                    ))))
                                    .size(px(28.0))
                                    .rounded(px(7.0))
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .cursor_pointer()
                                    .hover(move |s| s.bg(hexa(0xf05d67, 0.18)))
                                    .on_click(on_del)
                                    .child(icon(IconKind::Trash, 14.0, pal.danger)),
                            ),
                    );
                }
            }
        }

        div()
            .flex()
            .flex_col()
            .gap(px(10.0))
            .child(toggle_row(
                "set-qr-enabled",
                IconKind::Sparkles,
                t(
                    lang,
                    "Phản hồi nhanh khi từ chối cuộc gọi",
                    "Quick reply when declining calls",
                ),
                t(
                    lang,
                    "Rê chuột vào nút Từ chối cuộc gọi đến (1-1) để chọn và gửi ngay",
                    "Hover over the Decline button on incoming 1-on-1 calls to send a quick reply",
                ),
                cfg.quick_reply_enabled,
                false,
                pal,
                move |v, window, cx| {
                    apply_shell_patch(
                        &st_toggle,
                        json!({ "quick_reply_enabled": v }),
                        Some(window),
                        cx,
                    );
                },
            ))
            .child(
                div()
                    .w_full()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(8.0))
                    .child(
                        div()
                            .text_size(px(12.5))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(pal.text2)
                            .child(head_label),
                    )
                    .child(
                        div()
                            .id("set-qr-reset")
                            .px(px(8.0))
                            .py(px(4.0))
                            .rounded(px(7.0))
                            .flex()
                            .items_center()
                            .gap(px(5.0))
                            .text_size(px(12.0))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(pal.accent_fg)
                            .cursor_pointer()
                            .hover(move |s| s.bg(pal.accent_soft))
                            .on_click(cx.listener(move |this, _, window, cx| {
                                cx.stop_propagation();
                                this.editing_qr_idx = None;
                                apply_shell_patch(
                                    &st_reset,
                                    json!({ "quick_replies": window_state::default_quick_replies() }),
                                    Some(window),
                                    cx,
                                );
                            }))
                            .child(icon(IconKind::RotateCw, 12.5, pal.accent_fg))
                            .child(t(lang, "Khôi phục mẫu", "Reset defaults")),
                    ),
            )
            .child(list_col)
            .child(
                div()
                    .w_full()
                    .pt(px(8.0))
                    .border_t_1()
                    .border_color(pal.border)
                    .flex()
                    .items_center()
                    .gap(px(8.0))
                    .child(
                        div().flex_1().child(
                            Input::new(&self.qr_input)
                                .small()
                                .disabled(count >= 5)
                                .w_full(),
                        ),
                    )
                    .child(
                        div()
                            .id("set-qr-add")
                            .px(px(13.0))
                            .py(px(6.0))
                            .rounded(px(8.0))
                            .bg(pal.accent)
                            .text_color(pal.accent_ink)
                            .text_size(px(12.5))
                            .font_weight(FontWeight::SEMIBOLD)
                            .when(count >= 5, |d| d.opacity(0.45))
                            .when(count < 5, |d| {
                                d.cursor_pointer()
                                    .hover(move |s| s.bg(pal.accent2))
                                    .on_click(on_add)
                            })
                            .child(t(lang, "Thêm", "Add")),
                    ),
            )
            // --- Thẻ Tin nhắn nhanh (`/phím_tắt`) dùng chung cho cả Zalo · LINE · Telegram ---
            .child({
                let slash_items = self.store.read(cx).quick_replies.clone();
                let st_sl_reset = self.store.clone();
                let st_sl_add = self.store.clone();
                let key_inp = self.slash_key_input.clone();
                let title_inp = self.slash_title_input.clone();
                let body_inp = self.slash_body_input.clone();

                let mut sl_rows = div().w_full().flex().flex_col().gap(px(6.0));
                for (si, item) in slash_items.iter().enumerate() {
                    let st_sl_del = self.store.clone();
                    let del_id = item.id.clone();
                    sl_rows = sl_rows.child(
                        div()
                            .id(ElementId::Name(SharedString::from(format!("set-sl-item-{si}"))))
                            .w_full()
                            .px(px(10.0))
                            .py(px(8.0))
                            .rounded(px(10.0))
                            .bg(pal.surface)
                            .border_1()
                            .border_color(pal.border)
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap(px(8.0))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .flex()
                                    .flex_col()
                                    .gap(px(2.0))
                                    .child(
                                        div()
                                            .flex()
                                            .items_center()
                                            .gap(px(6.0))
                                            .child(
                                                div()
                                                    .px(px(7.0))
                                                    .py(px(1.5))
                                                    .rounded(px(5.0))
                                                    .bg(pal.accent_soft)
                                                    .text_size(px(11.5))
                                                    .font_weight(FontWeight::BOLD)
                                                    .text_color(pal.accent_fg)
                                                    .child(format!("/{}", item.shortcut)),
                                            )
                                            .child(
                                                div()
                                                    .text_size(px(12.0))
                                                    .font_weight(FontWeight::SEMIBOLD)
                                                    .text_color(pal.text)
                                                    .truncate()
                                                    .child(item.title.clone()),
                                            ),
                                    )
                                    .child(
                                        div()
                                            .text_size(px(11.5))
                                            .text_color(pal.muted)
                                            .truncate()
                                            .child(item.content.clone()),
                                    ),
                            )
                            .child(
                                div()
                                    .id(ElementId::Name(SharedString::from(format!("set-sl-del-{si}"))))
                                    .px(px(8.0))
                                    .py(px(4.0))
                                    .rounded(px(6.0))
                                    .bg(hexa(0xEF4444, 0.12))
                                    .text_size(px(11.0))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(pal.danger)
                                    .cursor_pointer()
                                    .on_click(move |_, _, cx| {
                                        st_sl_del.update(cx, |s, cx| {
                                            s.quick_replies.retain(|x| x.id != del_id);
                                            let _ = crate::app::quick_replies::save_quick_replies(
                                                &s.quick_replies,
                                            );
                                            s.show_toast("Đã xoá mẫu Tin nhắn nhanh", false, cx);
                                            cx.notify();
                                        });
                                    })
                                    .child("Xoá"),
                            ),
                    );
                }

                div()
                    .w_full()
                    .mt(px(14.0))
                    .pt(px(14.0))
                    .border_t_1()
                    .border_color(pal.border_strong)
                    .flex()
                    .flex_col()
                    .gap(px(9.0))
                    .child(
                        div()
                            .w_full()
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap(px(8.0))
                            .child(
                                div()
                                    .flex()
                                    .flex_col()
                                    .gap(px(2.0))
                                    .child(
                                        div()
                                            .text_size(px(13.0))
                                            .font_weight(FontWeight::BOLD)
                                            .text_color(pal.text)
                                            .child(format!(
                                                "Tin nhắn nhanh (/phím_tắt) — dùng chung 3 nền tảng ({})",
                                                slash_items.len()
                                            )),
                                    )
                                    .child(
                                        div()
                                            .text_size(px(11.5))
                                            .text_color(pal.muted)
                                            .child("Gõ dấu '/' ở đầu khung chat Zalo, LINE hoặc Telegram để chèn nhanh. Hỗ trợ biến {date}, {time}, {datetime}, {day}."),
                                    ),
                            )
                            .child(
                                div()
                                    .id("set-sl-reset")
                                    .px(px(8.0))
                                    .py(px(4.0))
                                    .rounded(px(7.0))
                                    .text_size(px(11.5))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(pal.accent_fg)
                                    .cursor_pointer()
                                    .hover(move |s| s.bg(pal.accent_soft))
                                    .on_click(move |_, _, cx| {
                                        st_sl_reset.update(cx, |s, cx| {
                                            s.quick_replies =
                                                crate::app::quick_replies::default_quick_replies();
                                            let _ = crate::app::quick_replies::save_quick_replies(
                                                &s.quick_replies,
                                            );
                                            s.show_toast("Đã khôi phục 4 mẫu Tin nhắn nhanh mặc định", false, cx);
                                            cx.notify();
                                        });
                                    })
                                    .child("Khôi phục mẫu"),
                            ),
                    )
                    .child(sl_rows)
                    .child(
                        div()
                            .w_full()
                            .p(px(10.0))
                            .rounded(px(10.0))
                            .bg(pal.surface)
                            .border_1()
                            .border_color(pal.border)
                            .flex()
                            .flex_col()
                            .gap(px(7.0))
                            .child(
                                div()
                                    .w_full()
                                    .flex()
                                    .items_center()
                                    .gap(px(8.0))
                                    .child(div().w(px(150.0)).child(Input::new(&self.slash_key_input).small().w_full()))
                                    .child(div().flex_1().child(Input::new(&self.slash_title_input).small().w_full())),
                            )
                            .child(
                                div()
                                    .w_full()
                                    .flex()
                                    .items_center()
                                    .gap(px(8.0))
                                    .child(div().flex_1().child(Input::new(&self.slash_body_input).small().w_full()))
                                    .child(
                                        div()
                                            .id("set-sl-add")
                                            .px(px(12.0))
                                            .py(px(6.0))
                                            .rounded(px(8.0))
                                            .bg(pal.accent)
                                            .text_color(pal.accent_ink)
                                            .text_size(px(12.0))
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .cursor_pointer()
                                            .hover(move |s| s.bg(pal.accent2))
                                            .on_click(move |_, window, cx| {
                                                let sc = crate::app::quick_replies::normalize_shortcut(
                                                    &key_inp.read(cx).value(),
                                                );
                                                let title = title_inp.read(cx).value().trim().to_string();
                                                let body = body_inp.read(cx).value().trim().to_string();
                                                if sc.is_empty() || body.is_empty() {
                                                    st_sl_add.update(cx, |s, cx| {
                                                        s.show_toast(
                                                            "Vui lòng nhập Phím tắt (không dấu) và Nội dung mẫu",
                                                            true,
                                                            cx,
                                                        );
                                                    });
                                                    return;
                                                }
                                                let final_title = if title.is_empty() {
                                                    format!("/{sc}")
                                                } else {
                                                    title
                                                };
                                                let now_id = format!(
                                                    "qr_{}",
                                                    std::time::SystemTime::now()
                                                        .duration_since(std::time::UNIX_EPOCH)
                                                        .map(|d| d.as_millis())
                                                        .unwrap_or(0)
                                                );
                                                st_sl_add.update(cx, |s, cx| {
                                                    if let Some(ex) = s
                                                        .quick_replies
                                                        .iter_mut()
                                                        .find(|x| x.shortcut == sc)
                                                    {
                                                        ex.title = final_title;
                                                        ex.content = body;
                                                    } else {
                                                        s.quick_replies.push(
                                                            crate::app::quick_replies::QuickReplyItem {
                                                                id: now_id,
                                                                shortcut: sc.clone(),
                                                                title: final_title,
                                                                content: body,
                                                            },
                                                        );
                                                    }
                                                    let _ = crate::app::quick_replies::save_quick_replies(
                                                        &s.quick_replies,
                                                    );
                                                    s.show_toast(
                                                        format!("Đã lưu phím tắt /{sc} cho cả Zalo, LINE & Telegram"),
                                                        false,
                                                        cx,
                                                    );
                                                    cx.notify();
                                                });
                                                key_inp.update(cx, |i, cx| {
                                                    i.set_value(String::new(), window, cx)
                                                });
                                                title_inp.update(cx, |i, cx| {
                                                    i.set_value(String::new(), window, cx)
                                                });
                                                body_inp.update(cx, |i, cx| {
                                                    i.set_value(String::new(), window, cx)
                                                });
                                            })
                                            .child("+ Lưu mẫu"),
                                    ),
                            ),
                    )
            })
            .into_any_element()
    }

    // -----------------------------------------------------------------------
    // Tab 5: Hệ thống (System)
    // -----------------------------------------------------------------------

    fn render_system_tab(
        &self,
        lang: Lang,
        cfg: &window_state::ShellSettings,
        upd: &UpdateState,
        pal: Palette,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let logo_el: AnyElement = if let Some(logo) = media_cache::dpchat_logo() {
            div()
                .size(px(40.0))
                .rounded(px(10.0))
                .overflow_hidden()
                .flex_shrink_0()
                .child(
                    img(ImageSource::Render(logo))
                        .size(px(40.0))
                        .rounded(px(10.0))
                        .object_fit(ObjectFit::Cover),
                )
                .into_any_element()
        } else {
            div()
                .size(px(40.0))
                .rounded(px(10.0))
                .bg(pal.accent)
                .flex()
                .items_center()
                .justify_center()
                .flex_shrink_0()
                .child(icon(IconKind::Chat, 20.0, pal.accent_ink))
                .into_any_element()
        };

        let cur_ver = format!("v{}", updater::CURRENT_VERSION);
        let has_notice = upd.has_update_notice();
        let can_self_replace = upd.install_kind.can_self_replace();

        let (status_text, status_color, progress_ratio, notes_line, release_url_opt): (
            String,
            gpui::Hsla,
            Option<f32>,
            Option<String>,
            Option<String>,
        ) = match &upd.phase {
            UpdatePhase::Idle => (
                t(
                    lang,
                    "Sẵn sàng kiểm tra phiên bản mới",
                    "Ready to check for updates",
                )
                .to_string(),
                pal.muted,
                None,
                None,
                None,
            ),
            UpdatePhase::Checking => (
                t(
                    lang,
                    "Đang kiểm tra phiên bản mới…",
                    "Checking for updates…",
                )
                .to_string(),
                pal.muted,
                None,
                None,
                None,
            ),
            UpdatePhase::UpToDate => {
                let text = match upd.last_checked_hm.as_deref().filter(|s| !s.is_empty()) {
                    Some(hm) => {
                        if lang.is_en() {
                            format!("You're up to date · Checked at {hm}")
                        } else {
                            format!("Bạn đang dùng phiên bản mới nhất · {hm}")
                        }
                    }
                    None => t(
                        lang,
                        "Bạn đang dùng phiên bản mới nhất",
                        "You're on the latest version",
                    )
                    .to_string(),
                };
                (text, pal.green, None, None, None)
            }
            UpdatePhase::Available(rel) => {
                let text = if !can_self_replace || rel.asset_url.is_none() {
                    if lang.is_en() {
                        format!("v{} available · Install via package manager or release page", rel.version)
                    } else {
                        format!("Có bản mới v{} · Tải từ trang phát hành hoặc trình quản lý gói", rel.version)
                    }
                } else if lang.is_en() {
                    format!("Version v{} is available", rel.version)
                } else {
                    format!("Có phiên bản mới v{}", rel.version)
                };
                let notes = if rel.notes.trim().is_empty() {
                    None
                } else {
                    Some(rel.notes.clone())
                };
                (
                    text,
                    pal.accent_fg,
                    None,
                    notes,
                    Some(rel.release_url.clone()),
                )
            }
            UpdatePhase::Downloading {
                release,
                downloaded,
                total,
            } => {
                let (pct, ratio, meta) = if *total > 0 {
                    let r = (*downloaded as f64 / *total as f64).clamp(0.0, 1.0);
                    let p = (r * 100.0).round() as u32;
                    (
                        p,
                        r as f32,
                        format!(
                            "{} / {}",
                            updater::format_mb(*downloaded),
                            updater::format_mb(*total)
                        ),
                    )
                } else {
                    (0, 0.15, updater::format_mb(*downloaded))
                };
                let text = if *total > 0 {
                    if lang.is_en() {
                        format!("Downloading v{}… {pct}% ({meta})", release.version)
                    } else {
                        format!("Đang tải v{}… {pct}% ({meta})", release.version)
                    }
                } else if lang.is_en() {
                    format!("Downloading v{}… {meta}", release.version)
                } else {
                    format!("Đang tải v{}… {meta}", release.version)
                };
                (text, pal.accent_fg, Some(ratio), None, None)
            }
            UpdatePhase::ReadyToRestart { release, .. } => {
                let text = if lang.is_en() {
                    format!("v{} downloaded — restart to apply", release.version)
                } else {
                    format!("Đã tải xong v{} — khởi động lại để áp dụng", release.version)
                };
                (text, pal.green, Some(1.0), None, None)
            }
            UpdatePhase::Applying(release) => {
                let text = if lang.is_en() {
                    format!("Applying v{}…", release.version)
                } else {
                    format!("Đang áp dụng v{}…", release.version)
                };
                (text, pal.accent_fg, Some(1.0), None, None)
            }
            UpdatePhase::Error(err) => (err.clone(), pal.danger, None, None, None),
        };

        let st_check = self.store.clone();
        let st_dl = self.store.clone();
        let st_apply = self.store.clone();

        let action_el: AnyElement = match &upd.phase {
            UpdatePhase::Checking => div()
                .px(px(11.0))
                .py(px(7.0))
                .rounded(px(9.0))
                .bg(pal.surface2)
                .border_1()
                .border_color(pal.border)
                .text_size(px(12.0))
                .font_weight(FontWeight::MEDIUM)
                .text_color(pal.muted)
                .whitespace_nowrap()
                .flex_shrink_0()
                .child(t(lang, "Đang kiểm tra…", "Checking…"))
                .into_any_element(),
            UpdatePhase::Downloading { .. } => div()
                .px(px(11.0))
                .py(px(7.0))
                .rounded(px(9.0))
                .bg(pal.accent_soft)
                .border_1()
                .border_color(hexa(pal.accent_rgb, 0.30))
                .text_size(px(12.0))
                .font_weight(FontWeight::MEDIUM)
                .text_color(pal.accent_fg)
                .whitespace_nowrap()
                .flex_shrink_0()
                .child(t(lang, "Đang tải…", "Downloading…"))
                .into_any_element(),
            UpdatePhase::Applying(_) => div()
                .px(px(11.0))
                .py(px(7.0))
                .rounded(px(9.0))
                .bg(pal.accent_soft)
                .text_size(px(12.0))
                .font_weight(FontWeight::MEDIUM)
                .text_color(pal.accent_fg)
                .whitespace_nowrap()
                .flex_shrink_0()
                .child(t(lang, "Đang cài…", "Applying…"))
                .into_any_element(),
            UpdatePhase::Available(rel) => {
                let direct = can_self_replace && rel.asset_url.is_some();
                let btn_label = if direct {
                    t(lang, "Cập nhật", "Update")
                } else {
                    t(lang, "Tải về", "Download")
                };
                let btn_icon = if direct {
                    IconKind::Download
                } else {
                    IconKind::ExternalLink
                };
                div()
                    .id("set-sys-update-go")
                    .px(px(12.0))
                    .py(px(7.0))
                    .rounded(px(9.0))
                    .bg(pal.accent)
                    .text_color(pal.accent_ink)
                    .flex()
                    .items_center()
                    .gap(px(6.0))
                    .text_size(px(12.0))
                    .font_weight(FontWeight::SEMIBOLD)
                    .whitespace_nowrap()
                    .flex_shrink_0()
                    .cursor_pointer()
                    .hover(move |s| s.bg(pal.accent2))
                    .active(move |s| s.opacity(0.86))
                    .on_click(move |_, _, cx| {
                        cx.stop_propagation();
                        updater_actions::start_download_update(st_dl.clone(), cx);
                    })
                    .child(icon(btn_icon, 13.5, pal.accent_ink))
                    .child(btn_label)
                    .into_any_element()
            }
            UpdatePhase::ReadyToRestart { .. } => div()
                .id("set-sys-update-restart")
                .px(px(12.0))
                .py(px(7.0))
                .rounded(px(9.0))
                .bg(pal.green)
                .text_color(hex(0xffffff))
                .flex()
                .items_center()
                .gap(px(6.0))
                .text_size(px(12.0))
                .font_weight(FontWeight::SEMIBOLD)
                .whitespace_nowrap()
                .flex_shrink_0()
                .cursor_pointer()
                .hover(move |s| s.opacity(0.92))
                .active(move |s| s.opacity(0.84))
                .on_click(move |_, _, cx| {
                    cx.stop_propagation();
                    updater_actions::apply_staged_update_and_restart(st_apply.clone(), cx);
                })
                .child(icon(IconKind::RotateCw, 13.5, hex(0xffffff)))
                .child(t(lang, "Khởi động lại", "Restart"))
                .into_any_element(),
            UpdatePhase::Idle | UpdatePhase::UpToDate | UpdatePhase::Error(_) => {
                let label = if matches!(upd.phase, UpdatePhase::Error(_)) {
                    t(lang, "Thử lại", "Retry")
                } else {
                    t(lang, "Kiểm tra", "Check")
                };
                div()
                    .id("set-sys-update-check")
                    .px(px(11.0))
                    .py(px(7.0))
                    .rounded(px(9.0))
                    .bg(pal.surface2)
                    .border_1()
                    .border_color(pal.border_strong)
                    .text_color(pal.text)
                    .flex()
                    .items_center()
                    .gap(px(6.0))
                    .text_size(px(12.0))
                    .font_weight(FontWeight::MEDIUM)
                    .whitespace_nowrap()
                    .flex_shrink_0()
                    .cursor_pointer()
                    .hover(move |s| s.bg(pal.surface3))
                    .active(move |s| s.opacity(0.84))
                    .on_click(move |_, _, cx| {
                        cx.stop_propagation();
                        updater_actions::check_for_updates_now(st_check.clone(), true, cx);
                    })
                    .child(icon(IconKind::RotateCw, 13.0, pal.text2))
                    .child(label)
                    .into_any_element()
            }
        };

        let latest_ver_raw = upd
            .available_version()
            .map(ToString::to_string)
            .or_else(|| upd.latest_known_version.clone());
        let latest_is_newer = latest_ver_raw
            .as_deref()
            .is_some_and(|v| updater::is_newer_version(updater::CURRENT_VERSION, v));
        let newer_count =
            updater::releases_newer_than(&upd.releases, updater::CURRENT_VERSION).len();
        let on_open_notes = cx.listener(|this, _, _, cx| {
            cx.stop_propagation();
            this.open_release_preview(cx);
        });
        let on_open_notes_row = cx.listener(|this, _, _, cx| {
            cx.stop_propagation();
            this.open_release_preview(cx);
        });

        // Tầng 1: Hero Card Phiên bản & Cập nhật
        let mut version_card = div()
            .w_full()
            .p(px(14.0))
            .rounded(px(12.0))
            .bg(pal.surface)
            .border_1()
            .border_color(if has_notice || latest_is_newer {
                hexa(pal.accent_rgb, if pal.is_dark { 0.42 } else { 0.36 })
            } else {
                pal.border
            })
            .flex()
            .flex_col()
            .gap(px(10.0))
            .child(
                div()
                    .w_full()
                    .flex()
                    .items_center()
                    .gap(px(12.0))
                    .child(logo_el)
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(0.0))
                            .flex()
                            .flex_col()
                            .gap(px(4.0))
                            .child(
                                div()
                                    .flex()
                                    .flex_wrap()
                                    .items_center()
                                    .gap(px(6.0))
                                    .child(
                                        div()
                                            .text_size(px(14.5))
                                            .font_weight(FontWeight::BOLD)
                                            .text_color(pal.text)
                                            .child("DPChat"),
                                    )
                                    .child(pill_badge(
                                        format!(
                                            "{} {cur_ver}",
                                            t(lang, "Hiện tại", "Current")
                                        ),
                                        pal.surface3,
                                        pal.text2,
                                    ))
                                    .when_some(latest_ver_raw.clone(), |el, lv| {
                                        let lv_lbl = if latest_is_newer {
                                            format!("{} v{lv}", t(lang, "Mới", "Latest"))
                                        } else {
                                            format!("{} v{lv}", t(lang, "Mới nhất", "Latest"))
                                        };
                                        let (bg, fg) = if latest_is_newer {
                                            (pal.accent_soft, pal.accent_fg)
                                        } else {
                                            (
                                                hexa(
                                                    0x22c55e,
                                                    if pal.is_dark { 0.18 } else { 0.13 },
                                                ),
                                                pal.green,
                                            )
                                        };
                                        el.child(pill_badge(lv_lbl, bg, fg))
                                    }),
                            )
                            .child(
                                div()
                                    .text_size(px(12.0))
                                    .text_color(status_color)
                                    .whitespace_normal()
                                    .child(status_text),
                            ),
                    )
                    .child(action_el),
            );

        if let Some(ratio) = progress_ratio {
            let fill_color = if matches!(upd.phase, UpdatePhase::ReadyToRestart { .. }) {
                pal.green
            } else {
                pal.accent
            };
            version_card = version_card.child(
                div()
                    .w_full()
                    .h(px(4.0))
                    .rounded_full()
                    .bg(pal.surface3)
                    .overflow_hidden()
                    .child(
                        div()
                            .h_full()
                            .w(relative(ratio.clamp(0.0, 1.0)))
                            .rounded_full()
                            .bg(fill_color),
                    ),
            );
        }

        // Hàng xem Release Notes dạng diff ngay trong ứng dụng (luôn hiện để người dùng click preview)
        let preview_summary = if let Some(notes) = notes_line {
            notes
        } else if upd.releases_loading {
            t(
                lang,
                "Đang tải nhật ký phiên bản từ GitHub Releases…",
                "Loading release notes from GitHub Releases…",
            )
            .to_string()
        } else if newer_count > 0 {
            if lang.is_en() {
                format!("{newer_count} newer release(s) since {cur_ver} · Click to preview diff")
            } else {
                format!("Có {newer_count} bản phát hành mới kể từ {cur_ver} · Bấm để xem diff")
            }
        } else if let Some(first) = upd.releases.first() {
            if lang.is_en() {
                format!("Release notes for {} · Click to preview in app", first.tag)
            } else {
                format!(
                    "Ghi chú phát hành {} · Bấm để xem ngay trong ứng dụng",
                    first.tag
                )
            }
        } else {
            t(
                lang,
                "Xem thay đổi các phiên bản (Release Notes) ngay trong ứng dụng",
                "View version release notes & changelog in app",
            )
            .to_string()
        };
        let _ = release_url_opt;
        version_card = version_card.child(
            div()
                .id("set-sys-release-preview-row")
                .w_full()
                .pt(px(8.0))
                .border_t_1()
                .border_color(pal.line_soft)
                .flex()
                .items_center()
                .justify_between()
                .gap(px(10.0))
                .cursor_pointer()
                .on_click(on_open_notes_row)
                .child(
                    div()
                        .flex_1()
                        .min_w(px(0.0))
                        .text_size(px(11.5))
                        .text_color(pal.muted)
                        .whitespace_normal()
                        .child(preview_summary),
                )
                .child(
                    div()
                        .id("set-sys-release-notes")
                        .px(px(9.0))
                        .py(px(4.5))
                        .rounded(px(7.0))
                        .bg(pal.accent_soft)
                        .border_1()
                        .border_color(hexa(pal.accent_rgb, 0.28))
                        .text_size(px(11.5))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(pal.accent_fg)
                        .whitespace_nowrap()
                        .flex_shrink_0()
                        .cursor_pointer()
                        .hover(move |s| s.opacity(0.9))
                        .on_click(on_open_notes)
                        .child(t(lang, "Xem Release Notes", "Release Notes")),
                ),
        );

        let st_auto = self.store.clone();
        let st_start_minimized = self.store.clone();
        let st_upd = self.store.clone();
        let st_tray = self.store.clone();

        // Tầng 2: Khối gộp công tắc Hệ thống (1 khung, kẻ mảnh line_soft)
        let system_group = div()
            .w_full()
            .rounded(px(12.0))
            .bg(pal.surface)
            .border_1()
            .border_color(pal.border)
            .overflow_hidden()
            .flex()
            .flex_col()
            .child(grouped_toggle_row(
                "set-sys-autostart",
                IconKind::Sparkles,
                t(
                    lang,
                    "Tự khởi động cùng hệ thống",
                    "Start automatically on login",
                ),
                t(
                    lang,
                    "Tự mở DPChat khi bạn đăng nhập máy tính",
                    "Launch DPChat automatically when you sign in",
                ),
                cfg.autostart,
                false,
                false,
                pal,
                move |v, window, cx| {
                    apply_shell_patch(&st_auto, json!({ "autostart": v }), Some(window), cx);
                },
            ))
            .child(grouped_toggle_row(
                "set-sys-start-minimized",
                IconKind::Bell,
                t(
                    lang,
                    "Khởi động thu nhỏ xuống khay",
                    "Start minimized to tray",
                ),
                t(
                    lang,
                    "Khi đã đăng nhập, bấm biểu tượng trên khay để mở cửa sổ chat",
                    "When signed in, click the tray icon to open the chat window",
                ),
                cfg.start_minimized,
                !SystemManager::tray_available() && !cfg.start_minimized,
                true,
                pal,
                move |v, window, cx| {
                    apply_shell_patch(
                        &st_start_minimized,
                        json!({ "start_minimized": v }),
                        Some(window),
                        cx,
                    );
                },
            ))
            .child(grouped_toggle_row(
                "set-sys-minimize-tray",
                IconKind::Bell,
                t(
                    lang,
                    "Thu gọn xuống khay hệ thống khi bấm đóng",
                    "Minimize to system tray when closing",
                ),
                t(
                    lang,
                    "Tắt tuỳ chọn này để bấm nút X thoát hẳn ứng dụng",
                    "Turn off to quit DPChat completely when closing the window",
                ),
                cfg.minimize_to_tray,
                false,
                true,
                pal,
                move |v, window, cx| {
                    apply_shell_patch(
                        &st_tray,
                        json!({ "minimize_to_tray": v }),
                        Some(window),
                        cx,
                    );
                },
            ))
            .child(grouped_toggle_row(
                "set-sys-autocheck",
                IconKind::RotateCw,
                t(
                    lang,
                    "Tự động kiểm tra cập nhật",
                    "Check for updates automatically",
                ),
                t(
                    lang,
                    "Kiểm tra phiên bản mới ở nền từ GitHub Releases",
                    "Silently check for new releases in the background",
                ),
                cfg.auto_check_updates,
                false,
                true,
                pal,
                move |v, window, cx| {
                    apply_shell_patch(
                        &st_upd,
                        json!({ "auto_check_updates": v }),
                        Some(window),
                        cx,
                    );
                },
            ));

        // Tầng 2b: Phím tắt dạng lưới 2×2 cân đối (bỏ nút Thoát DPChat thừa)
        let shortcuts_card = div()
            .w_full()
            .p(px(10.0))
            .rounded(px(12.0))
            .bg(pal.surface)
            .border_1()
            .border_color(pal.border)
            .flex()
            .flex_col()
            .gap(px(8.0))
            .child(
                div()
                    .w_full()
                    .flex()
                    .items_center()
                    .gap(px(8.0))
                    .child(kbd_row(
                        t(lang, "Thiết lập", "Settings"),
                        "Ctrl+Shift+P",
                        pal,
                    ))
                    .child(kbd_row(
                        t(lang, "Tìm hội thoại", "Search chats"),
                        "Ctrl+K",
                        pal,
                    )),
            )
            .child(
                div()
                    .w_full()
                    .flex()
                    .items_center()
                    .gap(px(8.0))
                    .child(kbd_row(
                        t(lang, "Dán ảnh / tệp", "Paste media"),
                        "Ctrl+V",
                        pal,
                    ))
                    .child(kbd_row(
                        t(lang, "Thoát ứng dụng", "Quit app"),
                        "Ctrl+Q",
                        pal,
                    )),
            );

        // Tầng 3: Footer gọn — hàng link (3) nằm trên dòng disclaimer (4)
        let footer = div()
            .w_full()
            .pt(px(12.0))
            .border_t_1()
            .border_color(pal.line_soft)
            .flex()
            .flex_col()
            .items_center()
            .gap(px(5.0))
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_center()
                    .gap(px(6.0))
                    .child(footer_link("set-sys-link-gh", t(lang, "Máy chủ cập nhật", "Update Server"), updater::GITHUB_URL, pal))
                    .child(div().text_size(px(11.0)).text_color(pal.faint).child("·"))
                    .child(footer_link(
                        "set-sys-link-rel",
                        t(lang, "Ghi chú phát hành", "Release notes"),
                        updater::RELEASES_URL,
                        pal,
                    ))
                    .child(div().text_size(px(11.0)).text_color(pal.faint).child("·"))
                    .child(footer_link(
                        "set-sys-link-issues",
                        t(lang, "Báo lỗi", "Report issue"),
                        updater::ISSUES_URL,
                        pal,
                    )),
            )
            .child(
                div()
                    .text_size(px(11.0))
                    .text_color(pal.faint)
                    .text_center()
                    .child(t(
                        lang,
                        "DPChat là ứng dụng nội bộ độc lập, không liên kết với VNG / Zalo.",
                        "DPChat is an independent desktop client, not affiliated with VNG / Zalo.",
                    )),
            );

        div()
            .w_full()
            .min_h(px(456.0))
            .flex()
            .flex_col()
            .gap(px(10.0))
            .child(section_title(
                t(lang, "Khoá bảo vệ ứng dụng (chung)", "App Lock security (global)"),
                pal,
            ))
            .child(self.render_app_lock_card(lang, pal, cx))
            .child(
                div()
                    .mt(px(2.0))
                    .child(section_title(
                        t(lang, "Phiên bản & cập nhật", "Version & updates"),
                        pal,
                    )),
            )
            .child(version_card)
            .child(
                div()
                    .mt(px(2.0))
                    .child(section_title(t(lang, "Hệ thống", "System"), pal)),
            )
            .child(system_group)
            .child(
                div()
                    .mt(px(2.0))
                    .child(section_title(t(lang, "Phím tắt", "Shortcuts"), pal)),
            )
            .child(shortcuts_card)
            .child(div().flex_1().min_h(px(12.0)))
            .child(footer)
            .into_any_element()
    }

    fn render_release_notes_preview(
        &self,
        lang: Lang,
        upd: &UpdateState,
        modal_h: f32,
        pal: Palette,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let cur_ver = updater::CURRENT_VERSION;
        let newer = updater::releases_newer_than(&upd.releases, cur_ver);
        let latest_ver = upd
            .available_version()
            .or(upd.latest_known_version.as_deref())
            .or_else(|| upd.releases.first().map(|r| r.version.as_str()))
            .unwrap_or(cur_ver);
        let has_newer = !newer.is_empty();

        let on_close = cx.listener(|this, _, _, cx| {
            cx.stop_propagation();
            this.release_preview_open = false;
            cx.notify();
        });
        let st_refresh = self.store.clone();
        let on_mode_diff = cx.listener(|this, _, _, cx| {
            cx.stop_propagation();
            this.release_diff_only = true;
            cx.notify();
        });
        let on_mode_all = cx.listener(|this, _, _, cx| {
            cx.stop_propagation();
            this.release_diff_only = false;
            cx.notify();
        });

        let header = div()
            .w_full()
            .flex_shrink_0()
            .pl(px(16.0))
            .pr(px(12.0))
            .py(px(12.0))
            .border_b_1()
            .border_color(pal.border)
            .flex()
            .items_center()
            .justify_between()
            .gap(px(10.0))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.0))
                    .min_w_0()
                    .child(icon(IconKind::Sparkles, 16.0, pal.accent_fg))
                    .child(
                        div()
                            .text_size(px(14.5))
                            .font_weight(FontWeight::BOLD)
                            .text_color(pal.text)
                            .child(t(lang, "Nhật ký phiên bản (Release Notes)", "Release Notes")),
                    )
                    .child(pill_badge(
                        if updater::is_newer_version(cur_ver, latest_ver) {
                            format!("v{cur_ver} → v{latest_ver}")
                        } else {
                            format!("v{cur_ver}")
                        },
                        pal.accent_soft,
                        pal.accent_fg,
                    )),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(6.0))
                    .child(
                        div()
                            .id("rn-refresh-btn")
                            .px(px(8.0))
                            .py(px(5.0))
                            .rounded(px(7.0))
                            .bg(pal.surface2)
                            .border_1()
                            .border_color(pal.border)
                            .flex()
                            .items_center()
                            .gap(px(5.0))
                            .text_size(px(11.5))
                            .text_color(pal.text2)
                            .cursor_pointer()
                            .hover(move |s| s.bg(pal.surface3))
                            .on_click(move |_, _, cx| {
                                cx.stop_propagation();
                                updater_actions::load_releases_history(st_refresh.clone(), true, cx);
                            })
                            .child(icon(IconKind::RotateCw, 12.0, pal.text2))
                            .child(t(lang, "Làm mới", "Refresh")),
                    )
                    .child(
                        div()
                            .id("rn-close-btn")
                            .size(px(28.0))
                            .rounded(px(8.0))
                            .flex()
                            .items_center()
                            .justify_center()
                            .cursor_pointer()
                            .hover(move |s| s.bg(pal.surface3))
                            .on_click(on_close)
                            .child(icon(IconKind::Close, 16.0, pal.muted)),
                    ),
            );

        let mode_bar = div()
            .w_full()
            .flex_shrink_0()
            .px(px(16.0))
            .py(px(9.0))
            .border_b_1()
            .border_color(pal.line_soft)
            .flex()
            .items_center()
            .justify_between()
            .gap(px(8.0))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(6.0))
                    .child(
                        div()
                            .id("rn-mode-diff")
                            .px(px(10.0))
                            .py(px(5.0))
                            .rounded(px(8.0))
                            .bg(if self.release_diff_only {
                                pal.accent_soft
                            } else {
                                pal.surface2
                            })
                            .border_1()
                            .border_color(if self.release_diff_only {
                                hexa(pal.accent_rgb, 0.35)
                            } else {
                                pal.border
                            })
                            .text_size(px(12.0))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(if self.release_diff_only {
                                pal.accent_fg
                            } else {
                                pal.muted
                            })
                            .cursor_pointer()
                            .on_click(on_mode_diff)
                            .child(if has_newer {
                                format!(
                                    "{} (+{})",
                                    t(lang, "Diff từ bản hiện tại", "Diff since current"),
                                    newer.len()
                                )
                            } else {
                                t(lang, "Diff từ bản hiện tại", "Diff since current").to_string()
                            }),
                    )
                    .child(
                        div()
                            .id("rn-mode-all")
                            .px(px(10.0))
                            .py(px(5.0))
                            .rounded(px(8.0))
                            .bg(if !self.release_diff_only {
                                pal.accent_soft
                            } else {
                                pal.surface2
                            })
                            .border_1()
                            .border_color(if !self.release_diff_only {
                                hexa(pal.accent_rgb, 0.35)
                            } else {
                                pal.border
                            })
                            .text_size(px(12.0))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(if !self.release_diff_only {
                                pal.accent_fg
                            } else {
                                pal.muted
                            })
                            .cursor_pointer()
                            .on_click(on_mode_all)
                            .child(format!(
                                "{} ({})",
                                t(lang, "Tất cả phiên bản", "All releases"),
                                upd.releases.len()
                            )),
                    ),
            )
            .child(
                div()
                    .id("rn-open-gh")
                    .flex()
                    .items_center()
                    .gap(px(4.0))
                    .text_size(px(11.5))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(pal.accent_fg)
                    .cursor_pointer()
                    .hover(move |s| s.underline())
                    .on_click(|_, _, cx| {
                        cx.stop_propagation();
                        open_external(updater::RELEASES_URL);
                    })
                    .child("GitHub Releases")
                    .child(icon(IconKind::ExternalLink, 11.5, pal.accent_fg)),
            );

        let mut content = div().w_full().flex().flex_col().gap(px(12.0));

        if upd.releases_loading && upd.releases.is_empty() {
            content = content.child(
                div()
                    .w_full()
                    .py(px(42.0))
                    .flex()
                    .items_center()
                    .justify_center()
                    .text_size(px(13.0))
                    .text_color(pal.muted)
                    .child(t(
                        lang,
                        "Đang tải danh sách phiên bản từ GitHub Releases…",
                        "Fetching releases from GitHub…",
                    )),
            );
        } else if let Some(err) = upd.releases_error.as_deref() {
            if upd.releases.is_empty() {
                content = content.child(
                    div()
                        .w_full()
                        .p(px(14.0))
                        .rounded(px(10.0))
                        .bg(hexa(0xf05d67, if pal.is_dark { 0.14 } else { 0.08 }))
                        .border_1()
                        .border_color(hexa(0xf05d67, 0.35))
                        .text_size(px(12.5))
                        .text_color(pal.danger)
                        .whitespace_normal()
                        .child(err.to_string()),
                );
            }
        } else {
            let entries_to_show: Vec<&updater::ReleaseEntry> = if self.release_diff_only {
                if !newer.is_empty() {
                    newer
                } else {
                    content = content.child(
                        div()
                            .w_full()
                            .px(px(12.0))
                            .py(px(10.0))
                            .rounded(px(10.0))
                            .bg(hexa(0x22c55e, if pal.is_dark { 0.14 } else { 0.09 }))
                            .border_1()
                            .border_color(hexa(0x22c55e, 0.32))
                            .flex()
                            .items_center()
                            .gap(px(8.0))
                            .text_size(px(12.5))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(pal.green)
                            .child(format!(
                                "✓ {} (v{cur_ver})",
                                t(
                                    lang,
                                    "Bạn đang sử dụng phiên bản mới nhất",
                                    "You are already on the latest release"
                                )
                            )),
                    );
                    upd.releases
                        .iter()
                        .find(|r| r.version == cur_ver)
                        .or_else(|| upd.releases.first())
                        .into_iter()
                        .collect()
                }
            } else {
                if upd.releases.len() > 1 {
                    let mut chips = div()
                        .w_full()
                        .flex()
                        .flex_wrap()
                        .items_center()
                        .gap(px(6.0));
                    let all_sel = self.selected_release_tag.is_none();
                    chips = chips.child(
                        div()
                            .id("rn-tag-all")
                            .px(px(9.0))
                            .py(px(4.0))
                            .rounded(px(7.0))
                            .bg(if all_sel { pal.accent_soft } else { pal.surface2 })
                            .border_1()
                            .border_color(if all_sel {
                                hexa(pal.accent_rgb, 0.35)
                            } else {
                                pal.border
                            })
                            .text_size(px(11.5))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(if all_sel { pal.accent_fg } else { pal.text2 })
                            .cursor_pointer()
                            .on_click(cx.listener(|this, _, _, cx| {
                                cx.stop_propagation();
                                this.selected_release_tag = None;
                                cx.notify();
                            }))
                            .child(t(lang, "Tất cả", "All")),
                    );
                    for r in &upd.releases {
                        let tag_s = r.tag.clone();
                        let sel = self.selected_release_tag.as_deref() == Some(r.tag.as_str());
                        let is_cur = r.version == cur_ver;
                        let tag_click = tag_s.clone();
                        chips = chips.child(
                            div()
                                .id(ElementId::Name(SharedString::from(format!(
                                    "rn-tag-{tag_s}"
                                ))))
                                .px(px(9.0))
                                .py(px(4.0))
                                .rounded(px(7.0))
                                .bg(if sel { pal.accent_soft } else { pal.surface2 })
                                .border_1()
                                .border_color(if sel {
                                    hexa(pal.accent_rgb, 0.35)
                                } else {
                                    pal.border
                                })
                                .text_size(px(11.5))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(if sel { pal.accent_fg } else { pal.text2 })
                                .cursor_pointer()
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    cx.stop_propagation();
                                    this.selected_release_tag = Some(tag_click.clone());
                                    cx.notify();
                                }))
                                .child(if is_cur {
                                    format!("{} ({})", r.tag, t(lang, "đang dùng", "current"))
                                } else {
                                    r.tag.clone()
                                }),
                        );
                    }
                    content = content.child(chips);
                }
                if let Some(sel_tag) = self.selected_release_tag.as_deref() {
                    upd.releases
                        .iter()
                        .filter(|r| r.tag == sel_tag)
                        .collect()
                } else {
                    upd.releases.iter().collect()
                }
            };

            for rel in entries_to_show {
                let is_newer = updater::is_newer_version(cur_ver, &rel.version);
                let is_current = rel.version == cur_ver;
                let date_str = updater::format_release_date(&rel.published_at);
                let rel_url = rel.html_url.clone();
                let card_border = if is_newer {
                    hexa(0x22c55e, 0.38)
                } else if is_current {
                    hexa(pal.accent_rgb, 0.35)
                } else {
                    pal.border
                };

                content = content.child(
                    div()
                        .w_full()
                        .p(px(13.0))
                        .rounded(px(11.0))
                        .bg(pal.surface)
                        .border_1()
                        .border_color(card_border)
                        .flex()
                        .flex_col()
                        .gap(px(8.0))
                        .child(
                            div()
                                .w_full()
                                .flex()
                                .items_center()
                                .justify_between()
                                .gap(px(8.0))
                                .child(
                                    div()
                                        .flex()
                                        .flex_wrap()
                                        .items_center()
                                        .gap(px(6.0))
                                        .child(
                                            div()
                                                .text_size(px(13.5))
                                                .font_weight(FontWeight::BOLD)
                                                .text_color(pal.text)
                                                .child(rel.title.clone()),
                                        )
                                        .when(is_newer, |el| {
                                            el.child(pill_badge(
                                                format!("+ {}", t(lang, "Mới hơn", "Newer")),
                                                hexa(
                                                    0x22c55e,
                                                    if pal.is_dark { 0.20 } else { 0.14 },
                                                ),
                                                pal.green,
                                            ))
                                        })
                                        .when(is_current, |el| {
                                            el.child(pill_badge(
                                                t(lang, "Đang cài", "Installed"),
                                                pal.accent_soft,
                                                pal.accent_fg,
                                            ))
                                        }),
                                )
                                .child(
                                    div()
                                        .flex()
                                        .items_center()
                                        .gap(px(8.0))
                                        .flex_shrink_0()
                                        .when(!date_str.is_empty(), |el| {
                                            el.child(
                                                div()
                                                    .text_size(px(11.0))
                                                    .text_color(pal.muted)
                                                    .child(date_str),
                                            )
                                        })
                                        .child(
                                            div()
                                                .id(ElementId::Name(SharedString::from(format!(
                                                    "rn-ext-{}",
                                                    rel.tag
                                                ))))
                                                .text_size(px(11.0))
                                                .text_color(pal.accent_fg)
                                                .cursor_pointer()
                                                .hover(move |s| s.underline())
                                                .on_click(move |_, _, cx| {
                                                    cx.stop_propagation();
                                                    open_external(&rel_url);
                                                })
                                                .child(icon(
                                                    IconKind::ExternalLink,
                                                    12.0,
                                                    pal.accent_fg,
                                                )),
                                        ),
                                ),
                        )
                        .child(render_release_markdown(&rel.body, pal, lang)),
                );
            }
        }

        let card = div()
            .w(px(620.0))
            .h(px(modal_h))
            .rounded(px(16.0))
            .bg(pal.glass)
            .border_1()
            .border_color(pal.border_strong)
            .shadow_lg()
            .overflow_hidden()
            .flex()
            .flex_col()
            .child(header)
            .child(mode_bar)
            .child(
                div()
                    .id("rn-body-scroll")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .px(px(16.0))
                    .py(px(12.0))
                    .child(content),
            );

        let view_close = cx.entity();
        modal_backdrop(
            "release-notes-preview-backdrop",
            pal,
            move |_, cx| {
                view_close.update(cx, |this, cx| {
                    this.release_preview_open = false;
                    cx.notify();
                });
            },
            card,
        )
    }
}

impl Render for SettingsModalView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let (is_open, target_tab, lang, cfg, hidden_pin_count, update_state, zalo_logged, line_logged, tg_logged) = {
            let s = self.store.read(cx);
            (
                s.settings_open,
                s.settings_target_tab,
                s.lang(),
                s.shell_settings.clone(),
                s.hidden_pin_count(),
                s.update_state.clone(),
                s.logged_in,
                s.line_logged_in,
                s.tg_logged_in,
            )
        };
        if !is_open {
            self.was_open = false;
            return div().into_any_element();
        }
        if !self.was_open {
            self.was_open = true;
            if let Some(idx) = target_tab {
                self.tab = SettingsTab::from_index(idx);
            }
            if self.tab == SettingsTab::System {
                updater_actions::load_releases_history(self.store.clone(), false, cx);
            }
            if self.tab == SettingsTab::Zalo {
                self.load_account_display_seen(false, cx);
                crate::app::nuc_vault::refresh_status(self.store.clone(), cx);
            }
            if self.tab == SettingsTab::Line || self.tab == SettingsTab::Telegram {
                crate::app::nuc_vault::refresh_status(self.store.clone(), cx);
            }
        }
        if self.last_lang != lang {
            self.last_lang = lang;
            self.pin_input.update(cx, |inp, cx| {
                inp.set_placeholder(
                    t(lang, "Nhập 4 chữ số (vd 1234)", "Enter 4 digits (e.g. 1234)"),
                    window,
                    cx,
                );
            });
            self.qr_input.update(cx, |inp, cx| {
                inp.set_placeholder(
                    t(
                        lang,
                        "Thêm câu phản hồi nhanh mới (tối đa 5 câu)…",
                        "Add a new quick reply (up to 5)…",
                    ),
                    window,
                    cx,
                );
            });
            self.qr_edit_input.update(cx, |inp, cx| {
                inp.set_placeholder(
                    t(
                        lang,
                        "Nhập nội dung phản hồi nhanh…",
                        "Enter quick reply message…",
                    ),
                    window,
                    cx,
                );
            });
        }

        let pal = palette(&cfg.theme);
        let has_update_notice = update_state.has_update_notice();
        let update_ready = matches!(update_state.phase, UpdatePhase::ReadyToRestart { .. });

        let view_close = cx.entity();
        let on_close_header = cx.listener(|this, _, _, cx| {
            this.close(cx);
        });

        let header_logo: AnyElement = if let Some(logo) = media_cache::dpchat_logo() {
            img(ImageSource::Render(logo))
                .size(px(28.0))
                .rounded(px(7.0))
                .object_fit(ObjectFit::Cover)
                .flex_shrink_0()
                .into_any_element()
        } else {
            div()
                .size(px(28.0))
                .rounded(px(7.0))
                .bg(pal.accent_soft)
                .flex()
                .items_center()
                .justify_center()
                .flex_shrink_0()
                .child(icon(IconKind::Settings, 15.0, pal.accent_fg))
                .into_any_element()
        };

        // Top header matching `.settings-head` in main
        let header = div()
            .w_full()
            .flex_shrink_0()
            .pl(px(16.0))
            .pr(px(12.0))
            .py(px(12.0))
            .border_b_1()
            .border_color(pal.border)
            .flex()
            .items_center()
            .justify_between()
            .gap(px(10.0))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(9.0))
                    .min_w_0()
                    .child(header_logo)
                    .child(
                        div()
                            .text_size(px(15.5))
                            .font_weight(FontWeight::BOLD)
                            .text_color(pal.text)
                            .child(t(lang, "Thiết lập DPChat", "DPChat Settings")),
                    ),
            )
            .child(
                div()
                    .id("settings-close-btn")
                    .size(px(28.0))
                    .rounded(px(8.0))
                    .flex()
                    .items_center()
                    .justify_center()
                    .cursor_pointer()
                    .hover(move |s| s.bg(pal.surface3))
                    .on_click(on_close_header)
                    .child(icon(IconKind::Close, 16.0, pal.muted)),
            );

        // Sidebar điều hướng 2 nhóm rõ ràng: Chung toàn ứng dụng + Nền tảng chat (Zalo / LINE / Telegram)
        let sidebar_bg = if pal.is_dark {
            hexa(0x0b101b, 0.72)
        } else {
            pal.surface2
        };

        let make_nav_item = |tab_item: SettingsTab, cx: &mut Context<Self>| {
            let is_active = self.tab == tab_item;
            let on_tab = cx.listener(move |this, _, _, cx| {
                this.select_tab(tab_item, cx);
            });
            let accent_rgb_opt = match tab_item {
                SettingsTab::Zalo => Some(0x0068ff),
                SettingsTab::Line => Some(0x06c755),
                SettingsTab::Telegram => Some(0x2aabee),
                _ => None,
            };
            let (row_bg, row_border, row_fg, ic_color) = if is_active {
                let ac = accent_rgb_opt.unwrap_or(pal.accent_rgb);
                (
                    hexa(ac, if pal.is_dark { 0.18 } else { 0.11 }),
                    hexa(ac, if pal.is_dark { 0.34 } else { 0.28 }),
                    if pal.is_dark { hex(0xffffff) } else { pal.text },
                    hex(ac),
                )
            } else {
                (
                    gpui::transparent_black(),
                    gpui::transparent_black(),
                    pal.text2,
                    accent_rgb_opt.map(hex).unwrap_or(pal.muted),
                )
            };
            let mut item = div()
                .id(tab_item.id())
                .w_full()
                .px(px(10.0))
                .py(px(7.5))
                .rounded(px(9.0))
                .bg(row_bg)
                .border_1()
                .border_color(row_border)
                .flex()
                .items_center()
                .justify_between()
                .gap(px(8.0))
                .cursor_pointer()
                .hover(move |s| {
                    if is_active {
                        s
                    } else {
                        s.bg(pal.surface3)
                    }
                })
                .on_click(on_tab)
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(8.0))
                        .min_w_0()
                        .flex_1()
                        .child(icon(tab_item.icon_kind(), 14.5, ic_color))
                        .child(
                            div()
                                .text_size(px(12.2))
                                .font_weight(if is_active {
                                    FontWeight::SEMIBOLD
                                } else {
                                    FontWeight::MEDIUM
                                })
                                .text_color(row_fg)
                                .truncate()
                                .child(tab_item.label(lang)),
                        ),
                );
            match tab_item {
                SettingsTab::System if has_update_notice => {
                    item = item.child(
                        div()
                            .size(px(7.0))
                            .rounded_full()
                            .flex_shrink_0()
                            .bg(if update_ready { pal.green } else { pal.accent }),
                    );
                }
                SettingsTab::Zalo => {
                    item = item.child(
                        div()
                            .size(px(7.0))
                            .rounded_full()
                            .flex_shrink_0()
                            .bg(if zalo_logged { hex(0x0068ff) } else { pal.faint }),
                    );
                }
                SettingsTab::Line => {
                    item = item.child(
                        div()
                            .size(px(7.0))
                            .rounded_full()
                            .flex_shrink_0()
                            .bg(if line_logged { hex(0x06c755) } else { pal.faint }),
                    );
                }
                SettingsTab::Telegram => {
                    item = item.child(
                        div()
                            .size(px(7.0))
                            .rounded_full()
                            .flex_shrink_0()
                            .bg(if tg_logged { hex(0x2aabee) } else { pal.faint }),
                    );
                }
                _ => {}
            }
            item
        };

        let mut sidebar = div()
            .w(px(212.0))
            .flex_shrink_0()
            .h_full()
            .bg(sidebar_bg)
            .border_r_1()
            .border_color(pal.border)
            .p(px(10.0))
            .flex()
            .flex_col()
            .gap(px(3.0))
            .child(
                div()
                    .px(px(8.0))
                    .pt(px(4.0))
                    .pb(px(4.0))
                    .text_size(px(10.5))
                    .font_weight(FontWeight::BOLD)
                    .text_color(pal.muted)
                    .child(t(lang, "CHUNG TOÀN ỨNG DỤNG", "GENERAL APP")),
            );
        for tab_item in SettingsTab::general_tabs() {
            sidebar = sidebar.child(make_nav_item(tab_item, cx));
        }
        sidebar = sidebar
            .child(div().my(px(7.0)).h(px(1.0)).w_full().bg(pal.line_soft))
            .child(
                div()
                    .px(px(8.0))
                    .pb(px(4.0))
                    .text_size(px(10.5))
                    .font_weight(FontWeight::BOLD)
                    .text_color(pal.muted)
                    .child(t(lang, "NỀN TẢNG CHAT", "CHAT PLATFORMS")),
            );
        for tab_item in SettingsTab::platform_tabs() {
            sidebar = sidebar.child(make_nav_item(tab_item, cx));
        }

        let body: AnyElement = match self.tab {
            SettingsTab::General => self.render_general_tab(lang, &cfg, pal, cx),
            SettingsTab::Notifications => self.render_notifications_tab(lang, &cfg, pal, cx),
            SettingsTab::SyncStorage => self.render_sync_storage_tab(lang, &cfg, pal, cx),
            SettingsTab::System => self.render_system_tab(lang, &cfg, &update_state, pal, cx),
            SettingsTab::Zalo => self.render_zalo_tab(lang, &cfg, hidden_pin_count, pal, cx),
            SettingsTab::Line => self.render_line_tab(lang, &cfg, pal, cx),
            SettingsTab::Telegram => self.render_telegram_tab(lang, &cfg, pal, cx),
        };

        let content_head = div()
            .w_full()
            .px(px(18.0))
            .pt(px(12.0))
            .pb(px(8.0))
            .border_b_1()
            .border_color(pal.line_soft)
            .flex_shrink_0()
            .flex()
            .flex_col()
            .gap(px(2.0))
            .child(
                div()
                    .text_size(px(14.5))
                    .font_weight(FontWeight::BOLD)
                    .text_color(pal.text)
                    .child(self.tab.label(lang)),
            )
            .child(
                div()
                    .text_size(px(11.5))
                    .text_color(pal.muted)
                    .child(self.tab.subtitle(lang)),
            );

        let vp_h = f32::from(window.viewport_size().height);
        let vp_w = f32::from(window.viewport_size().width);
        let modal_h = (vp_h - 68.0).clamp(580.0, 760.0);
        let modal_w = (vp_w - 48.0).clamp(640.0, 780.0);

        if self.release_preview_open {
            return self.render_release_notes_preview(lang, &update_state, modal_h, pal, cx);
        }

        let card = div()
            .relative()
            .w(px(modal_w))
            .h(px(modal_h))
            .max_h(px(780.0))
            .rounded(px(16.0))
            .bg(pal.glass)
            .border_1()
            .border_color(pal.border_strong)
            .shadow_lg()
            .overflow_hidden()
            .flex()
            .flex_col()
            .child(header)
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .flex()
                    .flex_row()
                    .overflow_hidden()
                    .child(sidebar)
                    .child(
                        div()
                            .relative()
                            .flex_1()
                            .min_w_0()
                            .min_h_0()
                            .h_full()
                            .overflow_hidden()
                            .flex()
                            .flex_col()
                            .child(content_head)
                            .child(
                                div()
                                    .relative()
                                    .flex_1()
                                    .min_h_0()
                                    .w_full()
                                    .overflow_hidden()
                                    .flex()
                                    .flex_col()
                                    .child(
                                        div()
                                            .id("settings-body-scroll")
                                            .flex_1()
                                            .min_h_0()
                                            .w_full()
                                            .overflow_y_scroll()
                                            .track_scroll(&self.body_scroll)
                                            .px(px(18.0))
                                            .pt(px(10.0))
                                            .pb(px(14.0))
                                            .child(body),
                                    )
                                    .child(vertical_scrollbar(
                                        "settings-body-scrollbar",
                                        &self.body_scroll,
                                        pal,
                                    )),
                            ),
                    ),
            )
            .when(self.sidebar_config_open, |el| {
                el.child(self.render_sidebar_config_popup(lang, &cfg, modal_h, pal, cx))
            });

        let backdrop = modal_backdrop(
            "settings-modal-backdrop",
            pal,
            move |_, cx| {
                view_close.update(cx, |this, cx| this.close(cx));
            },
            card,
        );

        if self.primary_hex_open && (self.picker_drag_sv || self.picker_drag_hue) {
            let view_dm = cx.entity().clone();
            let view_du = cx.entity().clone();
            let view_do = cx.entity().clone();
            let capture = div()
                .id("set-pri-drag-capture")
                .absolute()
                .inset_0()
                .occlude()
                .cursor(gpui::CursorStyle::Crosshair)
                .on_mouse_move(move |ev: &gpui::MouseMoveEvent, window, cx| {
                    cx.stop_propagation();
                    let pos = ev.position;
                    let left_down = ev.pressed_button == Some(MouseButton::Left);
                    view_dm.update(cx, |this, cx| {
                        if !left_down {
                            if this.picker_drag_sv || this.picker_drag_hue {
                                this.picker_drag_sv = false;
                                this.picker_drag_hue = false;
                                this.apply_picker_hsv_live(true, window, cx);
                            }
                            return;
                        }
                        if this.picker_drag_sv {
                            this.update_sv_from_pos(pos, false, window, cx);
                        } else if this.picker_drag_hue {
                            this.update_hue_from_pos(pos, false, window, cx);
                        }
                    });
                })
                .on_mouse_up(MouseButton::Left, move |_, window, cx| {
                    cx.stop_propagation();
                    view_du.update(cx, |this, cx| {
                        if this.picker_drag_sv || this.picker_drag_hue {
                            this.picker_drag_sv = false;
                            this.picker_drag_hue = false;
                            this.apply_picker_hsv_live(true, window, cx);
                        }
                    });
                })
                .on_mouse_up_out(MouseButton::Left, move |_, window, cx| {
                    view_do.update(cx, |this, cx| {
                        if this.picker_drag_sv || this.picker_drag_hue {
                            this.picker_drag_sv = false;
                            this.picker_drag_hue = false;
                            this.apply_picker_hsv_live(true, window, cx);
                        }
                    });
                });
            div()
                .absolute()
                .inset_0()
                .child(backdrop)
                .child(gpui::deferred(capture).with_priority(80))
                .into_any_element()
        } else {
            backdrop
        }
    }
}

/// Hàm tiện ích nhúng `SettingsModalView` vào cửa sổ chính (`src/ui/mod.rs`).
pub fn render_settings_modal(view: &Entity<SettingsModalView>) -> AnyElement {
    view.clone().into_any_element()
}

// ---------------------------------------------------------------------------
// Modal Đồng bộ lịch sử tin nhắn từ điện thoại (`transfer-sync-v2`)
// ---------------------------------------------------------------------------

fn sync_step_chip(label: &'static str, done: bool, active: bool, pal: Palette) -> AnyElement {
    let (bg, fg, border) = if done {
        (
            hexa(0x22c55e, if pal.is_dark { 0.16 } else { 0.12 }),
            pal.green,
            hexa(0x22c55e, 0.35),
        )
    } else if active {
        (pal.accent_soft, pal.accent_fg, hexa(pal.accent_rgb, 0.35))
    } else {
        (pal.surface2, pal.muted, pal.border)
    };
    div()
        .flex_1()
        .px(px(8.0))
        .py(px(6.0))
        .rounded(px(8.0))
        .bg(bg)
        .border_1()
        .border_color(border)
        .flex()
        .items_center()
        .justify_center()
        .text_size(px(11.5))
        .font_weight(if done || active {
            FontWeight::SEMIBOLD
        } else {
            FontWeight::MEDIUM
        })
        .text_color(fg)
        .whitespace_nowrap()
        .child(label)
        .into_any_element()
}

/// Dựng hộp thoại Đồng bộ lịch sử tin nhắn (`transfer-sync-v2`).
pub fn render_sync_modal(
    store: &Entity<AppStore>,
    _window: &mut Window,
    cx: &mut App,
) -> AnyElement {
    let (is_open, lang, pal, sync_msg, prog) = {
        let s = store.read(cx);
        (
            s.sync_open,
            s.lang(),
            palette(&s.shell_settings.theme),
            s.sync_msg.clone(),
            s.sync_progress.clone(),
        )
    };
    if !is_open {
        return div().into_any_element();
    }

    let step_idx = if prog.done && prog.error.is_none() {
        3
    } else if prog.phase == "message" || prog.status_code == 5 || prog.messages > 0 {
        2
    } else if prog.status_code == 4 || (prog.running && prog.phase == "conversation") {
        1
    } else {
        0
    };

    let show_bar = prog.running || (prog.done && prog.error.is_none() && prog.percent > 0);

    let progress_meta = if prog.messages > 0 {
        if lang.is_en() {
            format!("{} messages · {} chats", prog.messages, prog.conversations)
        } else {
            format!("{} tin nhắn · {} hội thoại", prog.messages, prog.conversations)
        }
    } else if prog.conversations > 0 {
        if lang.is_en() {
            format!("{} chats", prog.conversations)
        } else {
            format!("{} hội thoại", prog.conversations)
        }
    } else if prog.running {
        t(
            lang,
            "Đang chờ điện thoại gửi dữ liệu…",
            "Waiting for phone to send data…",
        )
        .to_string()
    } else {
        t(lang, "Hoàn tất", "Completed").to_string()
    };

    let status_display = if !sync_msg.trim().is_empty() {
        sync_msg
    } else if !prog.status.trim().is_empty() {
        prog.status.clone()
    } else {
        t(lang, "Sẵn sàng đồng bộ", "Ready to sync").to_string()
    };

    let st_close_bd = store.clone();
    let st_close_hd = store.clone();
    let st_close_btn = store.clone();
    let st_start = store.clone();
    let st_full = store.clone();
    let st_cancel = store.clone();

    let pct_f = (prog.percent.min(100) as f32) / 100.0;

    let mut body = div()
        .w_full()
        .p(px(18.0))
        .flex()
        .flex_col()
        .gap(px(12.0))
        .child(
            div()
                .text_size(px(12.5))
                .line_height(px(18.0))
                .text_color(pal.muted)
                .child(t(
                    lang,
                    "Mở Zalo trên điện thoại và bấm Đồng ý khi được hỏi. Toàn bộ dữ liệu sẽ đồng bộ liên tục trong một phiên duy nhất.",
                    "Open Zalo on your phone and tap Confirm when prompted. All data will sync continuously in a single session.",
                )),
        );

    if show_bar {
        body = body.child(
            div()
                .w_full()
                .p(px(12.0))
                .rounded(px(12.0))
                .bg(pal.surface)
                .border_1()
                .border_color(pal.border)
                .flex()
                .flex_col()
                .gap(px(10.0))
                .child(
                    div()
                        .w_full()
                        .flex()
                        .items_center()
                        .gap(px(6.0))
                        .child(sync_step_chip(
                            t(lang, "1. Xác nhận", "1. Confirm"),
                            step_idx >= 1,
                            step_idx == 0,
                            pal,
                        ))
                        .child(sync_step_chip(
                            t(lang, "2. Chuẩn bị", "2. Prepare"),
                            step_idx >= 2,
                            step_idx == 1,
                            pal,
                        ))
                        .child(sync_step_chip(
                            t(lang, "3. Đang tải tin", "3. Downloading"),
                            step_idx >= 3,
                            step_idx == 2,
                            pal,
                        )),
                )
                .child(
                    div()
                        .w_full()
                        .h(px(7.0))
                        .rounded_full()
                        .bg(pal.surface3)
                        .overflow_hidden()
                        .child(
                            div()
                                .h_full()
                                .w(relative(pct_f))
                                .rounded_full()
                                .bg(if prog.running { pal.accent } else { pal.green }),
                        ),
                )
                .child(
                    div()
                        .w_full()
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap(px(8.0))
                        .child(
                            div()
                                .text_size(px(12.0))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(pal.text)
                                .child(format!("{}%", prog.percent)),
                        )
                        .child(
                            div()
                                .text_size(px(11.5))
                                .text_color(pal.muted)
                                .child(progress_meta),
                        ),
                ),
        );
    }

    body = body.child(
        div()
            .w_full()
            .px(px(10.0))
            .py(px(8.0))
            .rounded(px(8.0))
            .bg(pal.surface3)
            .text_size(px(11.5))
            .text_color(pal.text)
            .child(status_display),
    );

    if let Some(err) = prog.error.clone() {
        body = body.child(
            div()
                .w_full()
                .px(px(10.0))
                .py(px(8.0))
                .rounded(px(8.0))
                .bg(hexa(0xf05d67, if pal.is_dark { 0.14 } else { 0.10 }))
                .border_1()
                .border_color(hexa(0xf05d67, 0.35))
                .text_size(px(11.5))
                .text_color(pal.danger)
                .child(err),
        );
    }

    let primary_btn: AnyElement = if prog.running {
        div()
            .px(px(13.0))
            .py(px(7.0))
            .rounded(px(9.0))
            .bg(pal.accent)
            .text_color(pal.accent_ink)
            .text_size(px(12.5))
            .font_weight(FontWeight::MEDIUM)
            .opacity(0.65)
            .child(t(lang, "Đang đồng bộ…", "Syncing…"))
            .into_any_element()
    } else {
        action_btn(
            "sync-start-inc",
            t(lang, "Bắt đầu đồng bộ", "Start sync"),
            true,
            false,
            pal,
            move |_, cx| {
                call_actions::sync_start_now(st_start.clone(), cx);
            },
        )
    };

    let secondary_btn: AnyElement = if prog.running {
        action_btn(
            "sync-cancel",
            t(lang, "Huỷ đồng bộ", "Cancel sync"),
            false,
            true,
            pal,
            move |_, cx| {
                call_actions::sync_cancel_now(st_cancel.clone(), cx);
            },
        )
    } else {
        action_btn(
            "sync-start-full",
            t(lang, "Đồng bộ lại toàn bộ", "Full resync"),
            false,
            false,
            pal,
            move |_, cx| {
                call_actions::sync_start_full_now(st_full.clone(), cx);
            },
        )
    };

    let close_btn = action_btn(
        "sync-close-btn",
        if prog.running {
            t(lang, "Chạy nền", "Run in background")
        } else {
            t(lang, "Đóng", "Close")
        },
        false,
        false,
        pal,
        move |_, cx| {
            st_close_btn.update(cx, |s, cx| {
                s.sync_open = false;
                cx.notify();
            });
        },
    );

    let card = div()
        .w(px(460.0))
        .max_w(px(500.0))
        .rounded(px(14.0))
        .bg(pal.glass)
        .border_1()
        .border_color(pal.border_strong)
        .shadow_lg()
        .overflow_hidden()
        .flex()
        .flex_col()
        .child(modal_header(
            t(lang, "Đồng bộ tin nhắn", "Sync messages"),
            pal,
            move |_, cx| {
                st_close_hd.update(cx, |s, cx| {
                    s.sync_open = false;
                    cx.notify();
                });
            },
        ))
        .child(body)
        .child(
            div()
                .w_full()
                .px(px(16.0))
                .py(px(12.0))
                .border_t_1()
                .border_color(pal.border)
                .flex()
                .items_center()
                .justify_end()
                .gap(px(8.0))
                .child(primary_btn)
                .child(secondary_btn)
                .child(close_btn),
        );

    modal_backdrop(
        "sync-modal-backdrop",
        pal,
        move |_, cx| {
            st_close_bd.update(cx, |s, cx| {
                s.sync_open = false;
                cx.notify();
            });
        },
        card,
    )
}
