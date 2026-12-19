//! Giao diện Telegram Native GPUI chuẩn **Telegram Desktop PC** tích hợp sâu DPChat:
//! - Chưa đăng nhập: cấu hình `API_ID` / `API_HASH` (1 lần, lưu ngoài Git), quét mã QR tự xoay
//!   chuẩn Telegram Desktop, chuyển sang Số điện thoại + OTP và hỗ trợ đầy đủ 2FA đám mây (SRP).
//! - Đã đăng nhập: đồng bộ đủ 4 thanh công cụ Rail DPChat (Tin nhắn · Danh bạ · Thông báo · Thu hồi & Thùng rác),
//!   bố cục 4 vùng chuẩn Telegram Desktop PC (Chat Folders · Hội thoại · Khung Chat · Thông tin & Shared Media),
//!   menu chuột phải tin nhắn & hội thoại, gửi ảnh/tệp/chụp màn hình/`Ctrl+V`, bảng Emoji/Icon, tìm kiếm nội dung
//!   cuộc trò chuyện (`Ctrl+F`) và Dịch tự động từng tin hoặc cả phòng chat.

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;

use base64::Engine as _;
use gpui::prelude::*;
use gpui::{
    div, img, list, point, px, AnyElement, App, BoxShadow, ClipboardEntry, Context, Entity,
    ExternalPaths, Focusable as _, FollowMode, FontWeight, Hsla, ImageSource, KeyDownEvent,
    ListAlignment, ListOffset, ListScrollEvent, ListState, MouseButton, MouseDownEvent, ObjectFit,
    Render, RenderImage, ScrollHandle, SharedString, Subscription, Window,
};
use gpui_component::input::{Input, InputEvent, InputState, Textarea, TextareaState};
use gpui_component::tooltip::Tooltip;
use gpui_component::{ActiveTheme as _, Sizable};
use telegram_app::{
    TelegramBotCommand, TelegramButtonItem, TelegramContact, TelegramDialog, TelegramFolder,
    TelegramLinkItem, TelegramMember, TelegramMessage, TelegramProfile,
};

use crate::app::store::{AppStore, TgNotifItem};
use crate::app::{telegram_actions, translate};
use crate::ui::common::initials;
use crate::ui::icons::{icon, IconKind};
use crate::ui::theme::{hex, hexa, palette, Palette};

const TG_EMOJI_GROUPS: &[(&str, &[&str])] = &[
    (
        "Cảm xúc",
        &[
            "😀", "😄", "😁", "😆", "😅", "😂", "🤣", "🙂", "😉", "😊", "😍", "🥰", "😘", "😋",
            "😎", "🤩", "🤔", "🤨", "😐", "😴", "😢", "😭", "😤", "😡", "🤯", "🥳", "😇", "🤗",
            "🤭", "🫡", "🙃", "😌", "😏", "🥺", "😱", "😬",
        ],
    ),
    (
        "Tay & Tim",
        &[
            "👍", "👎", "👏", "🙌", "🙏", "🤝", "💪", "✌️", "👌", "🤙", "🫶", "👋", "🫡", "❤️",
            "🧡", "💛", "💚", "💙", "💜", "🖤", "🤍", "💔", "❤️‍🔥", "💕", "💖", "💯", "🔥", "✨",
            "⚡", "💥", "🎉", "🎊",
        ],
    ),
    (
        "Công việc",
        &[
            "✅", "❌", "⚠️", "📌", "📍", "📎", "📝", "📁", "📊", "📈", "💡", "🔔", "⏰", "📅",
            "📞", "💻", "📱", "🚀", "🎯", "🏆", "🎁", "☕", "🍵", "🍺", "🍜", "🌸", "🌙", "⭐",
            "☀️", "🌈", "🚗", "✈️",
        ],
    ),
];

/// Bảng màu Telegram đồng bộ 100% theo hệ thống `Palette` của DPChat / Zalo
/// (tự động đổi theo Sáng / Tối / Hệ thống và Màu chủ đạo `primary_color`).
#[derive(Clone, Copy)]
struct TgTheme {
    list_bg: Hsla,
    list_hover: Hsla,
    list_active: Hsla,
    list_active_fg: Hsla,
    chat_bg: Hsla,
    header_bg: Hsla,
    bubble_out: Hsla,
    bubble_out_border: Hsla,
    bubble_in: Hsla,
    bubble_meta: Hsla,
    text: Hsla,
    muted: Hsla,
    border: Hsla,
    accent_rgb: u32,
    accent: Hsla,
    accent_fg: Hsla,
    accent_soft: Hsla,
    accent_border: Hsla,
    accent_ink: Hsla,
    input_bg: Hsla,
}

fn tg_theme(pal: Palette) -> TgTheme {
    TgTheme {
        list_bg: pal.bg2,
        list_hover: pal.hover_subtle,
        list_active: pal.accent_soft,
        list_active_fg: pal.text,
        chat_bg: pal.chat_bg,
        header_bg: pal.surface,
        bubble_out: pal.mine,
        bubble_out_border: pal.mine_border,
        bubble_in: if pal.is_dark { pal.surface2 } else { pal.surface },
        bubble_meta: pal.muted,
        text: pal.text,
        muted: pal.muted,
        border: pal.border,
        accent_rgb: pal.accent_rgb,
        accent: pal.accent,
        accent_fg: pal.accent_fg,
        accent_soft: pal.accent_soft,
        accent_border: pal.accent_border,
        accent_ink: pal.accent_ink,
        input_bg: pal.composer_bg,
    }
}

/// 7 màu định danh người gửi chuẩn Telegram Desktop PC.
fn tg_peer_color(peer_id: i64) -> Hsla {
    const PALETTE: [u32; 7] = [
        0xE17076, // Đỏ san hô
        0xFAA774, // Cam ấm
        0xA695E7, // Tím oải hương
        0x7BC862, // Xanh lá
        0x6EC9CB, // Ngọc lam
        0x65AADD, // Xanh trời
        0xEE7AAE, // Hồng
    ];
    let idx = (peer_id.unsigned_abs() % (PALETTE.len() as u64)) as usize;
    hex(PALETTE[idx])
}

fn local_dt(ts_ms: i64) -> Option<time::OffsetDateTime> {
    if ts_ms <= 0 {
        return None;
    }
    let secs = ts_ms / 1000;
    let utc = time::OffsetDateTime::from_unix_timestamp(secs).ok()?;
    let off = time::UtcOffset::current_local_offset()
        .unwrap_or_else(|_| time::UtcOffset::from_hms(7, 0, 0).unwrap());
    Some(utc.to_offset(off))
}

fn fmt_hm(ts_ms: i64) -> String {
    local_dt(ts_ms)
        .map(|dt| format!("{:02}:{:02}", dt.hour(), dt.minute()))
        .unwrap_or_default()
}

fn fmt_conv_time(ts_ms: i64) -> String {
    let Some(dt) = local_dt(ts_ms) else {
        return String::new();
    };
    let now_ms = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0);
    if let Some(now_dt) = local_dt(now_ms) {
        if dt.date() == now_dt.date() {
            return format!("{:02}:{:02}", dt.hour(), dt.minute());
        }
        if dt.date().next_day() == Some(now_dt.date()) {
            return "Hôm qua".into();
        }
    }
    format!("{:02}/{:02}", dt.day(), dt.month() as u8)
}

fn fmt_day_key(ts_ms: i64) -> (i32, u8, u8) {
    local_dt(ts_ms)
        .map(|dt| (dt.year(), dt.month() as u8, dt.day()))
        .unwrap_or((0, 0, 0))
}

fn fmt_day_label(ts_ms: i64) -> String {
    let Some(dt) = local_dt(ts_ms) else {
        return String::new();
    };
    let now_ms = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0);
    if let Some(now_dt) = local_dt(now_ms) {
        if dt.date() == now_dt.date() {
            return "Hôm nay".into();
        }
        if dt.date().next_day() == Some(now_dt.date()) {
            return "Hôm qua".into();
        }
    }
    format!("{:02}/{:02}/{}", dt.day(), dt.month() as u8, dt.year())
}

fn fmt_bytes(bytes: i64) -> String {
    if bytes <= 0 {
        return String::new();
    }
    let b = bytes as f64;
    if b < 1024.0 {
        format!("{bytes} B")
    } else if b < 1024.0 * 1024.0 {
        format!("{:.1} KB", b / 1024.0)
    } else {
        format!("{:.2} MB", b / (1024.0 * 1024.0))
    }
}

const DEFAULT_BOT_COMMANDS: &[(&str, &str)] = &[
    ("start", "Bắt đầu / Khởi động bot"),
    ("help", "Xem hướng dẫn & danh sách lệnh"),
    ("menu", "Mở menu chức năng chính"),
    ("settings", "Cài đặt tuỳ chọn"),
    ("cancel", "Huỷ thao tác hiện tại"),
];

#[derive(Default)]
struct MsgInteractives {
    links: Vec<TelegramLinkItem>,
    commands: Vec<String>,
    mentions: Vec<String>,
    hashtags: Vec<String>,
}

fn trim_trailing_punct(s: &str) -> &str {
    s.trim_end_matches(|c: char| matches!(c, '.' | ',' | ';' | ':' | '!' | '?' | ')' | ']' | '}' | '"' | '\''))
}

fn extract_msg_interactives(m: &TelegramMessage) -> MsgInteractives {
    let mut out = MsgInteractives::default();
    if !m.links_json.trim().is_empty() {
        if let Ok(parsed) = serde_json::from_str::<Vec<TelegramLinkItem>>(&m.links_json) {
            for item in parsed {
                if !item.url.trim().is_empty() && !out.links.iter().any(|x| x.url == item.url) {
                    out.links.push(item);
                }
            }
        }
    }
    for raw_tok in m.text.split_whitespace() {
        let tok = trim_trailing_punct(
            raw_tok.trim_start_matches(|c: char| matches!(c, '(' | '[' | '{' | '"' | '\'')),
        );
        if tok.is_empty() {
            continue;
        }
        let low = tok.to_ascii_lowercase();
        if low.starts_with("http://")
            || low.starts_with("https://")
            || low.starts_with("t.me/")
            || low.starts_with("telegram.me/")
            || low.starts_with("www.")
        {
            let url = if low.starts_with("http://") || low.starts_with("https://") {
                tok.to_string()
            } else {
                format!("https://{tok}")
            };
            if !out.links.iter().any(|x| x.url.eq_ignore_ascii_case(&url)) {
                out.links.push(TelegramLinkItem {
                    label: tok.to_string(),
                    url,
                });
            }
            continue;
        }
        if tok.starts_with('/') && tok.len() >= 2 && !tok.contains("://") {
            let cmd: String = tok
                .chars()
                .take_while(|c| *c == '/' || *c == '@' || *c == '_' || c.is_ascii_alphanumeric())
                .collect();
            if cmd.len() >= 2
                && cmd.chars().nth(1).is_some_and(|c| c.is_ascii_alphabetic())
                && !out.commands.iter().any(|x| x == &cmd)
            {
                out.commands.push(cmd);
            }
            continue;
        }
        if tok.starts_with('@') && tok.len() >= 4 {
            let un: String = tok
                .chars()
                .take_while(|c| *c == '@' || *c == '_' || c.is_ascii_alphanumeric())
                .collect();
            if un.len() >= 4 && !out.mentions.iter().any(|x| x.eq_ignore_ascii_case(&un)) {
                out.mentions.push(un);
            }
            continue;
        }
        if tok.starts_with('#') && tok.len() >= 2 {
            let tag: String = tok
                .chars()
                .take_while(|c| *c == '#' || *c == '_' || c.is_alphanumeric())
                .collect();
            if tag.len() >= 2 && !out.hashtags.iter().any(|x| x.eq_ignore_ascii_case(&tag)) {
                out.hashtags.push(tag);
            }
        }
    }
    out
}

fn parse_msg_buttons(m: &TelegramMessage) -> (Vec<Vec<TelegramButtonItem>>, Vec<Vec<TelegramButtonItem>>) {
    if m.buttons_json.trim().is_empty() {
        return (Vec::new(), Vec::new());
    }
    let Ok(rows) = serde_json::from_str::<Vec<Vec<TelegramButtonItem>>>(&m.buttons_json) else {
        return (Vec::new(), Vec::new());
    };
    let mut inline = Vec::new();
    let mut reply = Vec::new();
    for r in rows {
        let is_reply = r.first().map(|b| b.kind == "reply").unwrap_or(false);
        if is_reply {
            reply.push(r);
        } else {
            inline.push(r);
        }
    }
    (inline, reply)
}

/// Phát hiện đang gõ `@...` ở cuối nội dung ô chat Telegram.
fn trailing_tg_mention(draft: &str) -> Option<(usize, &str)> {
    let at_idx = draft.rfind('@')?;
    if at_idx > 0 {
        let prev = draft[..at_idx].chars().last()?;
        if !prev.is_whitespace() {
            return None;
        }
    }
    let q = &draft[at_idx + 1..];
    if q.chars().any(char::is_whitespace) {
        return None;
    }
    Some((at_idx, q))
}

/// Phát hiện đang gõ lệnh `/...` ở đầu ô chat Telegram.
fn trailing_tg_command(draft: &str) -> Option<&str> {
    let trimmed = draft.trim_start();
    let rest = trimmed.strip_prefix('/')?;
    if rest.chars().any(char::is_whitespace) {
        return None;
    }
    Some(rest)
}

#[allow(clippy::too_many_arguments)]
fn render_tg_avatar(
    store: &Entity<AppStore>,
    av_path: Option<&PathBuf>,
    peer_id: i64,
    title: &str,
    is_saved: bool,
    is_group: bool,
    is_channel: bool,
    ring_color: Hsla,
    size_px: f32,
    font_px: f32,
    cx: &mut App,
) -> AnyElement {
    let pal = palette(&store.read(cx).shell_settings.theme);
    let circle: AnyElement = if is_saved {
        div()
            .size(px(size_px))
            .rounded_full()
            .bg(pal.accent)
            .flex_shrink_0()
            .flex()
            .items_center()
            .justify_center()
            .child(icon(
                IconKind::StarFilled,
                (size_px * 0.44).clamp(15.0, 28.0),
                pal.accent_ink,
            ))
            .into_any_element()
    } else if let Some(arc_img) = av_path.and_then(|p| {
        let p_str = p.to_string_lossy();
        let bucket = if size_px >= 64.0 { 160 } else { 96 };
        crate::ui::common::request_avatar_image_for_store(store, &p_str, bucket, cx)
    }) {
        div()
            .size(px(size_px))
            .rounded_full()
            .overflow_hidden()
            .flex_shrink_0()
            .bg(tg_peer_color(peer_id))
            .child(
                img(ImageSource::Render(arc_img))
                    .size(px(size_px))
                    .rounded_full()
                    .object_fit(ObjectFit::Cover),
            )
            .into_any_element()
    } else {
        div()
            .size(px(size_px))
            .rounded_full()
            .bg(tg_peer_color(peer_id))
            .flex_shrink_0()
            .flex()
            .items_center()
            .justify_center()
            .text_size(px(font_px))
            .font_weight(FontWeight::BOLD)
            .text_color(hex(0xFFFFFF))
            .child(initials(title))
            .into_any_element()
    };

    if is_saved || (!is_group && !is_channel) {
        return circle;
    }

    let badge_sz = (size_px * 0.36).clamp(13.0, 18.0);
    let icon_sz = (badge_sz * 0.60).clamp(8.0, 11.5);
    let badge_kind = if is_channel {
        IconKind::Bell
    } else {
        IconKind::Users
    };
    div()
        .relative()
        .flex_shrink_0()
        .size(px(size_px))
        .child(circle)
        .child(
            div()
                .absolute()
                .bottom(px(-1.0))
                .right(px(-1.0))
                .size(px(badge_sz))
                .rounded_full()
                .bg(pal.accent)
                .border(px(1.5))
                .border_color(ring_color)
                .flex()
                .items_center()
                .justify_center()
                .child(icon(badge_kind, icon_sz, pal.accent_ink)),
        )
        .into_any_element()
}

enum TgChatRow {
    TopPad,
    LoadOlder,
    DaySep(String),
    Msg(usize),
    AlbumGroup(Vec<usize>),
    BottomPad,
}

pub struct TelegramWorkspaceView {
    store: Entity<AppStore>,
    api_id_input: Entity<InputState>,
    api_hash_input: Entity<InputState>,
    phone_input: Entity<InputState>,
    otp_input: Entity<InputState>,
    twofa_input: Entity<InputState>,
    search_input: Entity<InputState>,
    chat_search_input: Entity<InputState>,
    contact_search_input: Entity<InputState>,
    join_input: Entity<InputState>,
    acc_pin_input: Entity<InputState>,
    acc_old_pin_input: Entity<InputState>,
    draft_input: Entity<TextareaState>,
    msg_list_state: ListState,
    msg_scrolled_up: bool,
    prev_peer_id: Option<i64>,
    prev_entry_count: usize,
    prev_first_msg_id: i32,
    prev_search_hit_id: Option<i32>,
    list_scroll: ScrollHandle,
    qr_cache_b64: String,
    qr_cache_img: Option<Arc<RenderImage>>,
    editing_api: bool,
    menu_open: bool,
    emoji_cat: usize,
    contact_q: String,
    draft_text: String,
    suggest_idx: usize,
    reply_kb_hidden: bool,
    loaded_edit_key: Option<(i64, i32)>,
    screenshot_hide_window: bool,
    screenshot_monitors: Vec<crate::system::screenshot::MonitorInfo>,
    _subs: Vec<Subscription>,
}

impl TelegramWorkspaceView {
    pub fn new(store: Entity<AppStore>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let api_id_input = cx.new(|cx| InputState::new(window, cx).placeholder("Ví dụ: 21456789"));
        let api_hash_input =
            cx.new(|cx| InputState::new(window, cx).placeholder("Chuỗi 32 ký tự hex API_HASH…"));
        let phone_input = cx.new(|cx| {
            InputState::new(window, cx).placeholder("Số điện thoại quốc tế (vd: +84912345678)")
        });
        let otp_input = cx.new(|cx| {
            InputState::new(window, cx).placeholder("Nhập mã xác nhận 5 chữ số từ Telegram…")
        });
        let twofa_input = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("Nhập mật khẩu 2FA đám mây…")
                .masked(true)
        });
        let search_input = cx.new(|cx| InputState::new(window, cx).placeholder("Tìm kiếm…"));
        let chat_search_input = cx.new(|cx| {
            InputState::new(window, cx).placeholder("Tìm nội dung trong cuộc trò chuyện (Enter)…")
        });
        let contact_search_input =
            cx.new(|cx| InputState::new(window, cx).placeholder("Tìm tên, @username, số ĐT…"));
        let join_input = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("Nhập @username, t.me/tennhom hoặc t.me/+linkmoi…")
        });
        let acc_pin_input = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("Nhập mã PIN 6 chữ số…")
                .masked(true)
        });
        let acc_old_pin_input = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("Mã PIN cũ (6 chữ số)…")
                .masked(true)
        });
        let draft_input = cx.new(|cx| {
            TextareaState::new(window, cx)
                .auto_grow(1, 6)
                .soft_wrap(true)
                .submit_on_enter(true)
                .placeholder("Viết tin nhắn… (@ gọi tên, / lệnh, Ctrl+V dán ảnh)")
        });

        let mut subs = Vec::new();
        subs.push(cx.observe(&store, |_, _, cx| cx.notify()));

        subs.push(cx.subscribe_in(
            &search_input,
            window,
            move |this, input, ev: &InputEvent, _, cx| match ev {
                InputEvent::Change => {
                    let q = input.read(cx).value().to_string();
                    let empty = q.trim().is_empty();
                    this.store.update(cx, |s, cx| {
                        s.tg_search_q = q;
                        if empty {
                            s.tg_global_search_hits.clear();
                            s.tg_global_search_busy = false;
                        }
                        cx.notify();
                    });
                }
                InputEvent::PressEnter { .. } => {
                    let q = input.read(cx).value().to_string();
                    telegram_actions::search_global_messages(this.store.clone(), q, cx);
                }
                _ => {}
            },
        ));

        subs.push(cx.subscribe_in(
            &chat_search_input,
            window,
            move |this, input, ev: &InputEvent, _, cx| match ev {
                InputEvent::Change => {
                    let q = input.read(cx).value().to_string();
                    this.store.update(cx, |s, cx| {
                        s.tg_chat_search_q = q;
                        cx.notify();
                    });
                }
                InputEvent::PressEnter { .. } => {
                    let q = input.read(cx).value().to_string();
                    telegram_actions::search_in_active_chat(this.store.clone(), q, cx);
                }
                _ => {}
            },
        ));

        subs.push(cx.subscribe_in(
            &contact_search_input,
            window,
            move |this, input, ev: &InputEvent, _, cx| {
                if matches!(ev, InputEvent::Change) {
                    this.contact_q = input.read(cx).value().to_string();
                    cx.notify();
                }
            },
        ));

        subs.push(cx.subscribe_in(
            &join_input,
            window,
            move |this, input, ev: &InputEvent, _, cx| {
                if matches!(ev, InputEvent::PressEnter { .. }) {
                    let raw = input.read(cx).value().to_string();
                    telegram_actions::join_or_open_room(this.store.clone(), raw, true, cx);
                }
            },
        ));

        subs.push(cx.subscribe_in(
            &draft_input,
            window,
            move |this, input, ev: &InputEvent, window, cx| match ev {
                InputEvent::Change => {
                    this.draft_text = input.read(cx).value().to_string();
                    this.suggest_idx = 0;
                    cx.notify();
                }
                InputEvent::PressEnter { secondary, shift } => {
                    if input.read(cx).is_composing() {
                        return;
                    }
                    if !*shift || *secondary {
                        this.send_current_draft(window, cx);
                    }
                }
                _ => {}
            },
        ));

        let msg_list_state = ListState::new(0, ListAlignment::Bottom, px(320.0));
        msg_list_state.set_follow_mode(FollowMode::Tail);
        let weak_self = cx.entity().downgrade();
        msg_list_state.set_scroll_handler(move |ev: &ListScrollEvent, _window, cx| {
            let near_bottom = ev.is_following_tail || !ev.is_scrolled;
            let scrolled_up = !near_bottom;
            let _ = weak_self.update(cx, |this, cx| {
                if this.msg_scrolled_up != scrolled_up {
                    this.msg_scrolled_up = scrolled_up;
                    cx.notify();
                }
            });
        });

        Self {
            store,
            api_id_input,
            api_hash_input,
            phone_input,
            otp_input,
            twofa_input,
            search_input,
            chat_search_input,
            contact_search_input,
            join_input,
            acc_pin_input,
            acc_old_pin_input,
            draft_input,
            msg_list_state,
            msg_scrolled_up: false,
            prev_peer_id: None,
            prev_entry_count: 0,
            prev_first_msg_id: 0,
            prev_search_hit_id: None,
            list_scroll: ScrollHandle::new(),
            qr_cache_b64: String::new(),
            qr_cache_img: None,
            editing_api: false,
            menu_open: false,
            emoji_cat: 0,
            contact_q: String::new(),
            draft_text: String::new(),
            suggest_idx: 0,
            reply_kb_hidden: false,
            loaded_edit_key: None,
            screenshot_hide_window: true,
            screenshot_monitors: Vec::new(),
            _subs: subs,
        }
    }

    fn send_current_draft(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let txt = self.draft_input.read(cx).value().to_string();
        let (is_editing, has_pending) = {
            let s = self.store.read(cx);
            (s.tg_edit_msg.is_some(), !s.tg_pending_attachments.is_empty())
        };
        if txt.trim().is_empty() && !has_pending {
            return;
        }
        self.draft_text.clear();
        self.suggest_idx = 0;
        self.draft_input
            .update(cx, |inp, cx| inp.set_value("", window, cx));
        self.loaded_edit_key = None;
        self.store.update(cx, |s, _| {
            s.tg_cmd_menu_open = false;
        });
        if is_editing {
            telegram_actions::submit_edit_message(self.store.clone(), txt, cx);
        } else {
            telegram_actions::send_pending_and_text(self.store.clone(), txt, cx);
            self.msg_scrolled_up = false;
            self.msg_list_state.set_follow_mode(FollowMode::Tail);
            self.msg_list_state.scroll_to_end();
        }
    }

    fn clear_draft(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.draft_text.clear();
        self.suggest_idx = 0;
        self.draft_input
            .update(cx, |inp, cx| inp.set_value("", window, cx));
        self.loaded_edit_key = None;
    }

    fn take_draft_caption(&mut self, window: &mut Window, cx: &mut Context<Self>) -> String {
        let cap = self.draft_input.read(cx).value().to_string();
        if !cap.is_empty() {
            self.clear_draft(window, cx);
        }
        cap
    }

    fn insert_emoji(&mut self, em: &str, window: &mut Window, cx: &mut Context<Self>) {
        let cur = self.draft_input.read(cx).value().to_string();
        let next = format!("{cur}{em}");
        self.draft_text = next.clone();
        self.draft_input
            .update(cx, |inp, cx| inp.set_value(next, window, cx));
    }

    fn apply_mention_token(&mut self, token: &str, window: &mut Window, cx: &mut Context<Self>) {
        let cur = self.draft_input.read(cx).value().to_string();
        let next = if let Some((at_idx, _)) = trailing_tg_mention(&cur) {
            format!("{}{} ", &cur[..at_idx], token)
        } else {
            format!("{cur}{token} ")
        };
        self.draft_text = next.clone();
        self.suggest_idx = 0;
        self.draft_input
            .update(cx, |inp, cx| inp.set_value(next, window, cx));
        cx.notify();
    }

    fn apply_command_token(
        &mut self,
        cmd: &str,
        send_now: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let full = if cmd.starts_with('/') {
            cmd.to_string()
        } else {
            format!("/{cmd}")
        };
        self.store.update(cx, |s, _| {
            s.tg_cmd_menu_open = false;
        });
        self.suggest_idx = 0;
        if send_now {
            self.draft_text.clear();
            self.draft_input
                .update(cx, |inp, cx| inp.set_value("", window, cx));
            telegram_actions::send_text_message(self.store.clone(), full, cx);
            self.msg_scrolled_up = false;
            self.msg_list_state.set_follow_mode(FollowMode::Tail);
            self.msg_list_state.scroll_to_end();
        } else {
            let next = format!("{full} ");
            self.draft_text = next.clone();
            self.draft_input
                .update(cx, |inp, cx| inp.set_value(next, window, cx));
        }
        cx.notify();
    }

    fn decode_qr_image(&mut self, b64: &str) -> Option<Arc<RenderImage>> {
        if self.qr_cache_b64 == b64 && self.qr_cache_img.is_some() {
            return self.qr_cache_img.clone();
        }
        let raw = base64::engine::general_purpose::STANDARD.decode(b64).ok()?;
        let dyn_img = image::load_from_memory(&raw).ok()?;
        let mut rgba = dyn_img.to_rgba8();
        for px_chunk in rgba.chunks_exact_mut(4) {
            px_chunk.swap(0, 2);
        }
        let frame = image::Frame::new(rgba);
        let render_img = Arc::new(RenderImage::new(smallvec::smallvec![frame]));
        self.qr_cache_b64 = b64.to_string();
        self.qr_cache_img = Some(render_img.clone());
        Some(render_img)
    }

    fn render_login_screen(
        &mut self,
        api_configured: bool,
        api_id: i32,
        auth_mode: u8,
        phone_step: u8,
        twofa_hint: String,
        qr_b64: Option<String>,
        qr_busy: bool,
        busy: bool,
        status_msg: String,
        pal: Palette,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let tg = tg_theme(pal);
        let show_api_form = !api_configured || self.editing_api;
        let tg_core_now = telegram_actions::tg_core();
        let api_source = tg_core_now.api_source();
        let has_embedded_api = tg_core_now.has_embedded_api();
        let nuc_sync_ready = self.store.read(cx).shell_settings.nuc_vault_enabled
            && crate::app::nuc_vault::load_vault_token().is_some();

        let mut card = div()
            .w(px(450.0))
            .p(px(28.0))
            .rounded(px(16.0))
            .bg(pal.surface)
            .border_1()
            .border_color(pal.border_strong)
            .flex()
            .flex_col()
            .items_center()
            .gap(px(14.0))
            .child(
                div()
                    .size(px(56.0))
                    .rounded_full()
                    .bg(tg.accent)
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(icon(IconKind::Send, 26.0, tg.accent_ink)),
            )
            .child(
                div()
                    .text_size(px(18.0))
                    .font_weight(FontWeight::BOLD)
                    .text_color(pal.text)
                    .child(if show_api_form {
                        "Cấu hình Telegram API (1 lần duy nhất)"
                    } else if auth_mode == 2 {
                        "Xác minh 2 lớp (Mật khẩu đám mây)"
                    } else if auth_mode == 1 {
                        "Đăng nhập Telegram bằng Số điện thoại"
                    } else {
                        "Đăng nhập Telegram bằng mã QR"
                    }),
            );

        if show_api_form {
            let st_save = self.store.clone();
            let id_inp = self.api_id_input.clone();
            let hash_inp = self.api_hash_input.clone();
            card = card
                .child(
                    div()
                        .w_full()
                        .text_size(px(12.0))
                        .text_color(pal.text2)
                        .whitespace_normal()
                        .child(
                            "Giao thức chính chủ Telegram MTProto yêu cầu 1 cặp API_ID & API_HASH miễn phí (tạo trong 30 giây tại my.telegram.org/apps). Dữ liệu được lưu bảo mật ngay trong thư mục DPChat (ngoài Git).",
                        ),
                )
                .child(
                    div()
                        .id("tg-open-my-telegram")
                        .px(px(12.0))
                        .py(px(6.0))
                        .rounded(px(8.0))
                        .bg(hexa(tg.accent_rgb, 0.14))
                        .border_1()
                        .border_color(hexa(tg.accent_rgb, 0.4))
                        .text_size(px(12.0))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(tg.accent_fg)
                        .cursor_pointer()
                        .hover(|s| s.opacity(0.9))
                        .on_click(|_, _, _| {
                            let _ = open::that("https://my.telegram.org/apps");
                        })
                        .child("Mở https://my.telegram.org/apps để lấy API_ID / API_HASH"),
                )
                .child(
                    div()
                        .w_full()
                        .flex()
                        .flex_col()
                        .gap(px(6.0))
                        .child(
                            div()
                                .text_size(px(11.5))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(pal.text2)
                                .child("API_ID (số nguyên):"),
                        )
                        .child(Input::new(&self.api_id_input))
                        .child(
                            div()
                                .mt(px(4.0))
                                .text_size(px(11.5))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(pal.text2)
                                .child("API_HASH (chuỗi 32 ký tự):"),
                        )
                        .child(Input::new(&self.api_hash_input)),
                )
                .child(
                    div()
                        .w_full()
                        .flex()
                        .flex_wrap()
                        .items_center()
                        .justify_center()
                        .gap(px(8.0))
                        .child(
                            div()
                                .id("tg-save-api-btn")
                                .px(px(18.0))
                                .py(px(9.0))
                                .rounded(px(10.0))
                                .bg(tg.accent)
                                .text_size(px(13.0))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(tg.accent_ink)
                                .cursor_pointer()
                                .hover(|s| s.opacity(0.92))
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    let id_s = id_inp.read(cx).value().to_string();
                                    let hash_s = hash_inp.read(cx).value().to_string();
                                    this.editing_api = false;
                                    telegram_actions::save_api_config(
                                        st_save.clone(),
                                        id_s,
                                        hash_s,
                                        cx,
                                    );
                                }))
                                .child("Lưu cấu hình & Tạo mã QR"),
                        )
                        .when(
                            has_embedded_api
                                && api_source != Some(telegram_app::TelegramApiSource::Embedded),
                            |d| {
                                let st_rst = self.store.clone();
                                d.child(
                                    div()
                                        .id("tg-reset-default-api")
                                        .px(px(12.0))
                                        .py(px(9.0))
                                        .rounded(px(10.0))
                                        .bg(hexa(tg.accent_rgb, 0.14))
                                        .border_1()
                                        .border_color(hexa(tg.accent_rgb, 0.35))
                                        .text_size(px(12.0))
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(tg.accent_fg)
                                        .cursor_pointer()
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            this.editing_api = false;
                                            telegram_actions::reset_api_to_default(
                                                st_rst.clone(),
                                                cx,
                                            );
                                        }))
                                        .child("Dùng API mặc định DPChat"),
                                )
                            },
                        )
                        .when(nuc_sync_ready, |d| {
                            let st_nuc_pull = self.store.clone();
                            d.child(
                                div()
                                    .id("tg-sync-nuc-api")
                                    .px(px(12.0))
                                    .py(px(9.0))
                                    .rounded(px(10.0))
                                    .bg(pal.surface2)
                                    .border_1()
                                    .border_color(pal.border)
                                    .text_size(px(12.0))
                                    .text_color(pal.text)
                                    .cursor_pointer()
                                    .hover(|s| s.opacity(0.9))
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.editing_api = false;
                                        crate::app::nuc_vault::sync_tg_api_from_nuc_now(
                                            st_nuc_pull.clone(),
                                            cx,
                                        );
                                    }))
                                    .child("Lấy từ Trạm NUC"),
                            )
                        })
                        .when(api_configured, |d| {
                            d.child(
                                div()
                                    .id("tg-cancel-edit-api")
                                    .px(px(12.0))
                                    .py(px(9.0))
                                    .rounded(px(10.0))
                                    .bg(pal.surface2)
                                    .border_1()
                                    .border_color(pal.border)
                                    .text_size(px(12.5))
                                    .text_color(pal.text)
                                    .cursor_pointer()
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.editing_api = false;
                                        cx.notify();
                                    }))
                                    .child("Quay lại"),
                            )
                        }),
                );
        } else if auth_mode == 2 {
            let st_2fa = self.store.clone();
            let pwd_inp = self.twofa_input.clone();
            let hint_txt = if twofa_hint.is_empty() {
                "Tài khoản của bạn đã bật Xác minh 2 bước trên Telegram.".to_string()
            } else {
                format!("Gợi ý mật khẩu: {twofa_hint}")
            };
            card = card
                .child(
                    div()
                        .text_size(px(12.0))
                        .text_color(pal.text2)
                        .child(hint_txt),
                )
                .child(div().w_full().child(Input::new(&self.twofa_input)))
                .child(
                    div()
                        .id("tg-submit-2fa")
                        .px(px(20.0))
                        .py(px(9.0))
                        .rounded(px(10.0))
                        .bg(tg.accent)
                        .text_size(px(13.0))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(tg.accent_ink)
                        .cursor_pointer()
                        .hover(|s| s.opacity(0.92))
                        .on_click(move |_, _, cx| {
                            let pwd = pwd_inp.read(cx).value().to_string();
                            telegram_actions::submit_2fa_password(st_2fa.clone(), pwd, cx);
                        })
                        .child(if busy {
                            "Đang xác thực…"
                        } else {
                            "Xác nhận mật khẩu 2FA"
                        }),
                );
        } else if auth_mode == 1 {
            let st_send = self.store.clone();
            let st_verify = self.store.clone();
            let st_back_qr = self.store.clone();
            let phone_inp = self.phone_input.clone();
            let otp_inp = self.otp_input.clone();
            card = card
                .child(
                    div()
                        .w_full()
                        .flex()
                        .flex_col()
                        .gap(px(8.0))
                        .child(Input::new(&self.phone_input))
                        .when(phone_step == 1, |d| d.child(Input::new(&self.otp_input))),
                )
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(8.0))
                        .child(if phone_step == 0 {
                            div()
                                .id("tg-send-otp")
                                .px(px(18.0))
                                .py(px(9.0))
                                .rounded(px(10.0))
                                .bg(tg.accent)
                                .text_size(px(13.0))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(tg.accent_ink)
                                .cursor_pointer()
                                .hover(|s| s.opacity(0.92))
                                .on_click(move |_, _, cx| {
                                    let ph = phone_inp.read(cx).value().to_string();
                                    telegram_actions::request_phone_otp(st_send.clone(), ph, cx);
                                })
                                .child(if busy {
                                    "Đang gửi mã…"
                                } else {
                                    "Gửi mã xác nhận OTP"
                                })
                        } else {
                            div()
                                .id("tg-verify-otp")
                                .px(px(18.0))
                                .py(px(9.0))
                                .rounded(px(10.0))
                                .bg(tg.accent)
                                .text_size(px(13.0))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(tg.accent_ink)
                                .cursor_pointer()
                                .hover(|s| s.opacity(0.92))
                                .on_click(move |_, _, cx| {
                                    let code = otp_inp.read(cx).value().to_string();
                                    telegram_actions::verify_phone_otp(st_verify.clone(), code, cx);
                                })
                                .child(if busy {
                                    "Đang đăng nhập…"
                                } else {
                                    "Xác nhận OTP"
                                })
                        })
                        .child(
                            div()
                                .id("tg-switch-to-qr")
                                .px(px(12.0))
                                .py(px(9.0))
                                .rounded(px(10.0))
                                .bg(pal.surface2)
                                .border_1()
                                .border_color(pal.border)
                                .text_size(px(12.0))
                                .text_color(tg.accent_fg)
                                .cursor_pointer()
                                .on_click(move |_, _, cx| {
                                    st_back_qr.update(cx, |s, cx| {
                                        s.tg_auth_mode = 0;
                                        s.tg_phone_step = 0;
                                        cx.notify();
                                    });
                                    telegram_actions::start_qr_login(st_back_qr.clone(), cx);
                                })
                                .child("Quay lại quét QR"),
                        ),
                );
        } else {
            let qr_render = qr_b64.as_deref().and_then(|b| self.decode_qr_image(b));
            let st_new_qr = self.store.clone();
            let st_phone_mode = self.store.clone();

            let qr_box = div()
                .size(px(216.0))
                .rounded(px(14.0))
                .bg(hex(0xFFFFFF))
                .border_1()
                .border_color(pal.border)
                .flex()
                .items_center()
                .justify_center()
                .p(px(10.0))
                .child(if let Some(qr_img) = qr_render {
                    img(ImageSource::Render(qr_img))
                        .size(px(196.0))
                        .object_fit(ObjectFit::Contain)
                        .into_any_element()
                } else {
                    div()
                        .text_size(px(12.0))
                        .text_color(hex(0x475569))
                        .child(if qr_busy {
                            "Đang tạo mã QR…"
                        } else {
                            "Bấm Tạo mã QR mới"
                        })
                        .into_any_element()
                });

            card = card
                .child(qr_box)
                .child(
                    div()
                        .w_full()
                        .flex()
                        .flex_col()
                        .gap(px(4.0))
                        .text_size(px(12.0))
                        .text_color(pal.text2)
                        .child("1. Mở ứng dụng Telegram trên điện thoại")
                        .child("2. Vào Cài đặt → Thiết bị → Liên kết thiết bị máy tính")
                        .child("3. Hướng camera vào mã QR này để đăng nhập ngay"),
                )
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(8.0))
                        .child(
                            div()
                                .id("tg-refresh-qr")
                                .px(px(14.0))
                                .py(px(8.0))
                                .rounded(px(10.0))
                                .bg(tg.accent)
                                .text_size(px(12.5))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(tg.accent_ink)
                                .cursor_pointer()
                                .hover(|s| s.opacity(0.92))
                                .on_click(move |_, _, cx| {
                                    telegram_actions::start_qr_login(st_new_qr.clone(), cx);
                                })
                                .child("Tạo mã QR mới"),
                        )
                        .child(
                            div()
                                .id("tg-switch-phone")
                                .px(px(12.0))
                                .py(px(8.0))
                                .rounded(px(10.0))
                                .bg(pal.surface2)
                                .border_1()
                                .border_color(pal.border)
                                .text_size(px(12.5))
                                .text_color(tg.accent_fg)
                                .cursor_pointer()
                                .on_click(move |_, _, cx| {
                                    telegram_actions::cancel_qr_login(st_phone_mode.clone(), cx);
                                    st_phone_mode.update(cx, |s, cx| {
                                        s.tg_auth_mode = 1;
                                        s.tg_phone_step = 0;
                                        cx.notify();
                                    });
                                })
                                .child("Đăng nhập bằng SĐT"),
                        ),
                );
        }

        if !status_msg.is_empty() {
            card = card.child(
                div()
                    .w_full()
                    .px(px(10.0))
                    .py(px(6.0))
                    .rounded(px(8.0))
                    .bg(pal.surface2)
                    .text_size(px(11.5))
                    .text_color(pal.text2)
                    .whitespace_normal()
                    .child(status_msg),
            );
        }

        if api_configured && !self.editing_api {
            let api_label = match api_source {
                Some(telegram_app::TelegramApiSource::Embedded) => {
                    "API tích hợp sẵn DPChat · Đổi sang API riêng".to_string()
                }
                Some(telegram_app::TelegramApiSource::Nuc) => {
                    format!("API đồng bộ từ Trạm NUC (ID: {api_id}) · Đổi sang API riêng")
                }
                _ => {
                    format!("API riêng đang dùng (ID: {api_id}) · Đổi / Khôi phục mặc định")
                }
            };
            card = card.child(
                div()
                    .id("tg-edit-api-link")
                    .text_size(px(11.0))
                    .text_color(pal.muted)
                    .cursor_pointer()
                    .hover(|s| s.text_color(tg.accent_fg))
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.editing_api = true;
                        cx.notify();
                    }))
                    .child(api_label),
            );
        }

        let saved_accounts = telegram_actions::tg_core().list_accounts();
        if !saved_accounts.is_empty() {
            let st_switch_login = self.store.clone();
            card = card.child(
                div()
                    .id("tg-login-switch-saved")
                    .w_full()
                    .py(px(8.0))
                    .rounded(px(9.0))
                    .bg(hexa(tg.accent_rgb, 0.12))
                    .border_1()
                    .border_color(hexa(tg.accent_rgb, 0.35))
                    .flex()
                    .items_center()
                    .justify_center()
                    .text_size(px(12.0))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(tg.accent_fg)
                    .cursor_pointer()
                    .on_click(move |_, _, cx| {
                        telegram_actions::tg_open_account_modal(st_switch_login.clone(), cx);
                    })
                    .child(format!(
                        "Quay lại / Chuyển tài khoản Telegram đã lưu ({})",
                        saved_accounts.len()
                    )),
            );
        }

        let (acc_open, acc_list, acc_pin_target) = {
            let s = self.store.read(cx);
            (
                s.tg_account_modal_open,
                s.tg_accounts.clone(),
                s.tg_account_pin_target.clone(),
            )
        };
        let acc_modal = if acc_open {
            Some(self.render_account_modal(acc_list, acc_pin_target, pal, tg, cx))
        } else {
            None
        };

        div()
            .relative()
            .flex_1()
            .h_full()
            .bg(tg.chat_bg)
            .flex()
            .items_center()
            .justify_center()
            .p(px(20.0))
            .child(card)
            .children(acc_modal)
            .into_any_element()
    }

    /// Modal Đa tài khoản Telegram (cách ly phiên MTProto + khoá PIN 6 số riêng, đồng bộ chuẩn LINE).
    fn render_account_modal(
        &self,
        accounts: Vec<telegram_app::TelegramAccountSummary>,
        pin_target: Option<(i64, String, bool)>,
        pal: Palette,
        tg: TgTheme,
        _cx: &mut Context<Self>,
    ) -> AnyElement {
        let st_close_bg = self.store.clone();
        let st_close_x = self.store.clone();
        let st_add = self.store.clone();
        let st_logout = self.store.clone();

        let mut list_box = div().w_full().flex().flex_col().gap(px(6.0));
        if accounts.is_empty() {
            list_box = list_box.child(
                div()
                    .py(px(10.0))
                    .text_size(px(12.0))
                    .text_color(tg.muted)
                    .child("Chưa có tài khoản Telegram nào trong danh sách."),
            );
        } else {
            for (ai, acc) in accounts.iter().enumerate() {
                let st_sw = self.store.clone();
                let st_pin = self.store.clone();
                let uid = acc.user_id;
                let nm_sw = acc.name.clone();
                let nm_pin = acc.name.clone();
                let is_active = acc.is_active;
                let sub = if !acc.username.is_empty() {
                    format!("@{}", acc.username)
                } else if !acc.phone.is_empty() {
                    acc.phone.clone()
                } else {
                    format!("ID {}", acc.user_id)
                };
                list_box = list_box.child(
                    div()
                        .id(SharedString::from(format!("tg-acc-row-{ai}")))
                        .w_full()
                        .px(px(10.0))
                        .py(px(8.0))
                        .rounded(px(9.0))
                        .bg(if is_active {
                            hexa(tg.accent_rgb, 0.14)
                        } else {
                            tg.list_hover
                        })
                        .border_1()
                        .border_color(if is_active {
                            hexa(tg.accent_rgb, 0.45)
                        } else {
                            tg.border
                        })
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
                                                .text_size(px(12.5))
                                                .font_weight(FontWeight::BOLD)
                                                .text_color(tg.text)
                                                .truncate()
                                                .child(acc.name.clone()),
                                        )
                                        .when(is_active, |el| {
                                            el.child(
                                                div()
                                                    .px(px(6.0))
                                                    .py(px(1.5))
                                                    .rounded(px(5.0))
                                                    .bg(tg.accent)
                                                    .text_size(px(10.0))
                                                    .font_weight(FontWeight::BOLD)
                                                    .text_color(tg.accent_ink)
                                                    .child("Đang dùng"),
                                            )
                                        }),
                                )
                                .child(
                                    div()
                                        .text_size(px(11.0))
                                        .text_color(tg.muted)
                                        .child(format!(
                                            "{sub} · {}",
                                            if acc.has_pin {
                                                "Đã khoá PIN 6 số"
                                            } else {
                                                "Chưa đặt PIN"
                                            }
                                        )),
                                ),
                        )
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap(px(6.0))
                                .child(
                                    div()
                                        .id(SharedString::from(format!("tg-acc-pin-btn-{ai}")))
                                        .px(px(8.0))
                                        .py(px(4.5))
                                        .rounded(px(7.0))
                                        .bg(pal.surface2)
                                        .border_1()
                                        .border_color(pal.border)
                                        .text_size(px(11.0))
                                        .text_color(tg.text)
                                        .cursor_pointer()
                                        .on_click(move |_, _, cx| {
                                            cx.stop_propagation();
                                            telegram_actions::tg_start_pin_for_account(
                                                st_pin.clone(),
                                                uid,
                                                nm_pin.clone(),
                                                true,
                                                cx,
                                            );
                                        })
                                        .child(if acc.has_pin { "Đổi PIN" } else { "Đặt PIN" }),
                                )
                                .when(!is_active, |el| {
                                    el.child(
                                        div()
                                            .id(SharedString::from(format!("tg-acc-sw-btn-{ai}")))
                                            .px(px(9.0))
                                            .py(px(4.5))
                                            .rounded(px(7.0))
                                            .bg(tg.accent)
                                            .text_size(px(11.0))
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(tg.accent_ink)
                                            .cursor_pointer()
                                            .on_click(move |_, _, cx| {
                                                cx.stop_propagation();
                                                telegram_actions::tg_start_pin_for_account(
                                                    st_sw.clone(),
                                                    uid,
                                                    nm_sw.clone(),
                                                    false,
                                                    cx,
                                                );
                                            })
                                            .child("Chuyển"),
                                    )
                                }),
                        ),
                );
            }
        }

        let pin_form = pin_target.map(|(t_uid, t_name, is_set_pin)| {
            let has_old_pin = accounts
                .iter()
                .find(|a| a.user_id == t_uid)
                .map(|a| a.has_pin)
                .unwrap_or(false);
            let st_cancel_pin = self.store.clone();
            let st_submit = self.store.clone();
            let pin_in = self.acc_pin_input.clone();
            let old_pin_in = self.acc_old_pin_input.clone();
            div()
                .w_full()
                .p(px(10.0))
                .rounded(px(9.0))
                .bg(hexa(tg.accent_rgb, 0.10))
                .border_1()
                .border_color(hexa(tg.accent_rgb, 0.45))
                .flex()
                .flex_col()
                .gap(px(7.0))
                .child(
                    div()
                        .text_size(px(12.0))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(tg.text)
                        .child(if is_set_pin {
                            if has_old_pin {
                                format!("Đổi mã PIN 6 số cho {t_name}")
                            } else {
                                format!("Thiết lập mã PIN 6 số cho {t_name}")
                            }
                        } else if has_old_pin {
                            format!("Nhập mã PIN 6 số để chuyển sang {t_name}")
                        } else {
                            format!("Tạo mã PIN 6 số lần đầu để mở {t_name}")
                        }),
                )
                .when(is_set_pin && has_old_pin, |el| {
                    el.child(Input::new(&self.acc_old_pin_input).small().w_full())
                })
                .child(Input::new(&self.acc_pin_input).small().w_full())
                .child(
                    div()
                        .flex()
                        .items_center()
                        .justify_end()
                        .gap(px(8.0))
                        .child(
                            div()
                                .id("tg-acc-pin-cancel")
                                .px(px(10.0))
                                .py(px(5.0))
                                .rounded(px(7.0))
                                .bg(tg.list_hover)
                                .text_size(px(12.0))
                                .text_color(tg.muted)
                                .cursor_pointer()
                                .on_click(move |_, _, cx| {
                                    cx.stop_propagation();
                                    st_cancel_pin.update(cx, |s, cx| {
                                        s.tg_account_pin_target = None;
                                        cx.notify();
                                    });
                                })
                                .child("Huỷ"),
                        )
                        .child(
                            div()
                                .id("tg-acc-pin-ok")
                                .px(px(12.0))
                                .py(px(5.0))
                                .rounded(px(7.0))
                                .bg(tg.accent)
                                .text_size(px(12.0))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(tg.accent_ink)
                                .cursor_pointer()
                                .on_click(move |_, window, cx| {
                                    cx.stop_propagation();
                                    let p = pin_in.read(cx).value().to_string();
                                    let op = old_pin_in.read(cx).value().to_string();
                                    pin_in.update(cx, |i, cx| {
                                        i.set_value(String::new(), window, cx)
                                    });
                                    old_pin_in.update(cx, |i, cx| {
                                        i.set_value(String::new(), window, cx)
                                    });
                                    telegram_actions::tg_submit_account_pin(
                                        st_submit.clone(),
                                        p,
                                        op,
                                        cx,
                                    );
                                })
                                .child("Xác nhận"),
                        ),
                )
        });

        div()
            .id("tg-account-modal-bg")
            .absolute()
            .inset_0()
            .bg(hexa(0x000000, 0.55))
            .flex()
            .items_center()
            .justify_center()
            .on_mouse_down(MouseButton::Left, move |_, _, cx| {
                telegram_actions::tg_close_account_modal(st_close_bg.clone(), cx);
            })
            .child(
                div()
                    .id("tg-account-modal-card")
                    .w(px(450.0))
                    .p(px(16.0))
                    .rounded(px(14.0))
                    .bg(tg.list_bg)
                    .border_1()
                    .border_color(pal.border_strong)
                    .shadow_lg()
                    .flex()
                    .flex_col()
                    .gap(px(10.0))
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .child(
                                div()
                                    .text_size(px(14.5))
                                    .font_weight(FontWeight::BOLD)
                                    .text_color(tg.text)
                                    .child("Đa tài khoản Telegram & Mã PIN 6 số"),
                            )
                            .child(
                                div()
                                    .id("tg-acc-close")
                                    .size(px(26.0))
                                    .rounded_full()
                                    .hover(|s| s.bg(tg.list_hover))
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .cursor_pointer()
                                    .text_color(tg.muted)
                                    .on_click(move |_, _, cx| {
                                        telegram_actions::tg_close_account_modal(
                                            st_close_x.clone(),
                                            cx,
                                        );
                                    })
                                    .child("×"),
                            ),
                    )
                    .child(
                        div()
                            .text_size(px(11.5))
                            .text_color(tg.muted)
                            .child("Mỗi tài khoản Telegram có phiên MTProto và cơ sở dữ liệu riêng biệt, bảo vệ bằng PIN 6 số (PBKDF2)."),
                    )
                    .child(list_box)
                    .children(pin_form)
                    .child(
                        div()
                            .id("tg-acc-add-new")
                            .w_full()
                            .py(px(9.0))
                            .rounded(px(9.0))
                            .bg(hexa(tg.accent_rgb, 0.14))
                            .border_1()
                            .border_color(hexa(tg.accent_rgb, 0.45))
                            .flex()
                            .items_center()
                            .justify_center()
                            .text_size(px(12.5))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(tg.accent_fg)
                            .cursor_pointer()
                            .on_click(move |_, _, cx| {
                                cx.stop_propagation();
                                telegram_actions::tg_add_new_account(st_add.clone(), cx);
                            })
                            .child("+ Thêm tài khoản Telegram mới (QR / SĐT độc lập)"),
                    )
                    .child(
                        div()
                            .id("tg-acc-logout-cur")
                            .w_full()
                            .py(px(8.0))
                            .rounded(px(9.0))
                            .bg(hexa(0xEF4444, 0.10))
                            .border_1()
                            .border_color(hexa(0xEF4444, 0.30))
                            .flex()
                            .items_center()
                            .justify_center()
                            .gap(px(6.0))
                            .text_size(px(12.0))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(hex(0xEF4444))
                            .cursor_pointer()
                            .on_click(move |_, _, cx| {
                                cx.stop_propagation();
                                st_logout.update(cx, |s, _| s.tg_account_modal_open = false);
                                telegram_actions::logout(st_logout.clone(), cx);
                            })
                            .child(icon(IconKind::Logout, 14.0, hex(0xEF4444)))
                            .child("Đăng xuất tài khoản Telegram hiện tại"),
                    ),
            )
            .into_any_element()
    }
}

/// Vẽ nội dung tin nhắn Telegram giàu định dạng (`bold`, `italic`, `strike`, `underline`, `code`, `pre`, `blockquote` và **Spoiler che nền mờ bấm mở**).
fn render_tg_rich_text(
    peer_id: i64,
    msg_id: i32,
    text: &str,
    entities_json: &str,
    revealed: bool,
    store: Entity<AppStore>,
    tg: TgTheme,
) -> AnyElement {
    let ents: Vec<telegram_app::TelegramTextEntity> = if entities_json.trim().is_empty() {
        Vec::new()
    } else {
        serde_json::from_str(entities_json).unwrap_or_default()
    };
    if ents.is_empty() {
        return div()
            .text_size(px(13.5))
            .text_color(tg.text)
            .whitespace_normal()
            .child(text.to_string())
            .into_any_element();
    }

    // Lọc các khoảng hợp lệ không chồng lấn theo thứ tự start tăng dần
    let mut clean: Vec<telegram_app::TelegramTextEntity> = ents
        .into_iter()
        .filter(|e| {
            e.start < e.end
                && e.end <= text.len()
                && text.is_char_boundary(e.start)
                && text.is_char_boundary(e.end)
        })
        .collect();
    clean.sort_by_key(|e| (e.start, std::cmp::Reverse(e.end)));
    let mut non_overlap: Vec<telegram_app::TelegramTextEntity> = Vec::new();
    let mut last_end = 0usize;
    for e in clean {
        if e.start >= last_end {
            last_end = e.end;
            non_overlap.push(e);
        }
    }
    if non_overlap.is_empty() {
        return div()
            .text_size(px(13.5))
            .text_color(tg.text)
            .whitespace_normal()
            .child(text.to_string())
            .into_any_element();
    }

    // Chia đoạn văn bản theo từng dòng '\n' để giữ nguyên ngắt dòng trong GPUI
    let mut lines_col = div().w_full().flex().flex_col().gap(px(2.0));
    let mut line_start = 0usize;
    let mut seg_idx = 0usize;
    for (line_no, raw_line) in text.split('\n').enumerate() {
        let line_end = line_start + raw_line.len();
        if raw_line.is_empty() {
            lines_col = lines_col.child(div().h(px(6.0)));
            line_start = line_end + 1;
            continue;
        }
        let mut row = div()
            .w_full()
            .flex()
            .flex_wrap()
            .items_baseline()
            .gap(px(0.0));
        let mut cur = line_start;
        for e in &non_overlap {
            if e.end <= line_start {
                continue;
            }
            if e.start >= line_end {
                break;
            }
            let s = e.start.max(line_start);
            let en = e.end.min(line_end);
            if s > cur && text.is_char_boundary(cur) && text.is_char_boundary(s) {
                row = row.child(
                    div()
                        .text_size(px(13.5))
                        .text_color(tg.text)
                        .whitespace_normal()
                        .child(text[cur..s].to_string()),
                );
            }
            if s < en && text.is_char_boundary(s) && text.is_char_boundary(en) {
                let slice = text[s..en].to_string();
                let el: AnyElement = match e.kind.as_str() {
                    "bold" => div()
                        .text_size(px(13.5))
                        .font_weight(FontWeight::BOLD)
                        .text_color(tg.text)
                        .child(slice)
                        .into_any_element(),
                    "italic" => div()
                        .text_size(px(13.5))
                        .italic()
                        .text_color(tg.text)
                        .child(slice)
                        .into_any_element(),
                    "strike" => div()
                        .text_size(px(13.5))
                        .line_through()
                        .text_color(tg.muted)
                        .child(slice)
                        .into_any_element(),
                    "underline" => div()
                        .text_size(px(13.5))
                        .underline()
                        .text_color(tg.text)
                        .child(slice)
                        .into_any_element(),
                    "code" | "pre" => div()
                        .px(px(5.0))
                        .py(px(1.0))
                        .rounded(px(5.0))
                        .bg(hexa(0x64748B, 0.24))
                        .text_size(px(12.5))
                        .text_color(tg.text)
                        .child(slice)
                        .into_any_element(),
                    "blockquote" => div()
                        .w_full()
                        .pl(px(8.0))
                        .py(px(2.0))
                        .my(px(1.5))
                        .border_l_2()
                        .border_color(tg.accent)
                        .bg(hexa(tg.accent_rgb, 0.09))
                        .rounded_r(px(5.0))
                        .text_size(px(13.0))
                        .italic()
                        .text_color(tg.text)
                        .child(slice)
                        .into_any_element(),
                    "spoiler" => {
                        let st_sp = store.clone();
                        let sp_id = SharedString::from(format!(
                            "tg-sp-{peer_id}-{msg_id}-{line_no}-{seg_idx}"
                        ));
                        seg_idx += 1;
                        if revealed {
                            div()
                                .id(sp_id)
                                .px(px(4.0))
                                .py(px(0.5))
                                .rounded(px(5.0))
                                .bg(hexa(tg.accent_rgb, 0.14))
                                .text_size(px(13.5))
                                .text_color(tg.text)
                                .cursor_pointer()
                                .on_click(move |_, _, cx| {
                                    cx.stop_propagation();
                                    st_sp.update(cx, |st, cx| {
                                        st.tg_revealed_spoilers.remove(&(peer_id, msg_id));
                                        cx.notify();
                                    });
                                })
                                .child(slice)
                                .into_any_element()
                        } else {
                            let dots = "•".repeat(slice.chars().count().clamp(4, 16));
                            div()
                                .id(sp_id)
                                .px(px(6.0))
                                .py(px(1.0))
                                .rounded(px(5.0))
                                .bg(hexa(0x64748B, 0.68))
                                .hover(|s| s.bg(hexa(0x64748B, 0.85)))
                                .text_size(px(12.5))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(hex(0xE2E8F0))
                                .cursor_pointer()
                                .tooltip(|w, cx| {
                                    Tooltip::new("Nội dung Spoiler ẩn — nhấn để xem").build(w, cx)
                                })
                                .on_click(move |_, _, cx| {
                                    cx.stop_propagation();
                                    st_sp.update(cx, |st, cx| {
                                        st.tg_revealed_spoilers.insert((peer_id, msg_id));
                                        cx.notify();
                                    });
                                })
                                .child(format!("{dots} (xem)"))
                                .into_any_element()
                        }
                    }
                    _ => div()
                        .text_size(px(13.5))
                        .text_color(tg.text)
                        .child(slice)
                        .into_any_element(),
                };
                row = row.child(el);
                cur = en;
            }
        }
        if cur < line_end && text.is_char_boundary(cur) && text.is_char_boundary(line_end) {
            row = row.child(
                div()
                    .text_size(px(13.5))
                    .text_color(tg.text)
                    .whitespace_normal()
                    .child(text[cur..line_end].to_string()),
            );
        }
        lines_col = lines_col.child(row);
        line_start = line_end + 1;
    }
    lines_col.into_any_element()
}

struct TgSnap {
    pal: Palette,
    api_configured: bool,
    api_id: i32,
    logged_in: bool,
    profile: Option<TelegramProfile>,
    auth_mode: u8,
    phone_step: u8,
    twofa_hint: String,
    qr_b64: Option<String>,
    qr_busy: bool,
    status_msg: String,
    busy: bool,
    folders: Vec<TelegramFolder>,
    active_folder_id: i32,
    dialogs: Vec<TelegramDialog>,
    active_peer: Option<i64>,
    messages: Vec<TelegramMessage>,
    reply_to: Option<TelegramMessage>,
    edit_msg: Option<TelegramMessage>,
    forward_msg: Option<TelegramMessage>,
    deleted_msgs: Vec<TelegramMessage>,
    trashed_msgs: Vec<TelegramMessage>,
    deleted_count: i64,
    trash_count: i64,
    trash_sub_tab: u8,
    contacts: Vec<TelegramContact>,
    notifs: Vec<TgNotifItem>,
    rail_tab: u8,
    show_info: bool,
    info_media_tab: u8,
    shared_media: Vec<TelegramMessage>,
    show_archived: bool,
    search_q: String,
    emoji_open: bool,
    attach_open: bool,
    capture_open: bool,
    chat_search_open: bool,
    chat_search_q: String,
    chat_search_hits: Vec<TelegramMessage>,
    chat_search_idx: usize,
    media_thumbs: HashMap<(i64, i32), PathBuf>,
    avatars: HashMap<i64, PathBuf>,
    loading_older: bool,
    typing_peers: HashMap<i64, i64>,
    global_search_hits: Vec<TelegramMessage>,
    global_search_busy: bool,
    video_loading: HashSet<(i64, i32)>,
    jump_msg_id: Option<i32>,
    auto_translate_rooms: HashSet<String>,
    header_menu_open: bool,
    members_modal: Option<(i64, String)>,
    members: Vec<TelegramMember>,
    members_loading: bool,
    leave_confirm: Option<(i64, String, bool)>,
    join_modal_open: bool,
    join_busy: bool,
    active_members: Vec<TelegramMember>,
    bot_commands: Vec<TelegramBotCommand>,
    cmd_menu_open: bool,
    accounts: Vec<telegram_app::TelegramAccountSummary>,
    account_modal_open: bool,
    account_pin_target: Option<(i64, String, bool)>,
    quick_replies: Vec<crate::app::quick_replies::QuickReplyItem>,
    pending_attachments: Vec<crate::app::types::PendingAttachment>,
}

impl Render for TelegramWorkspaceView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let mention_active = trailing_tg_mention(&self.draft_text).is_some();
        let cmd_typing = trailing_tg_command(&self.draft_text).is_some();
        let snap = {
            let s = self.store.read(cx);
            let logged_in = s.tg_logged_in;
            let cmd_active = logged_in && (s.tg_cmd_menu_open || cmd_typing);
            let need_deleted = logged_in && s.tg_rail_tab == 4 && s.tg_trash_sub_tab == 0;
            let need_trashed = logged_in && s.tg_rail_tab == 4 && s.tg_trash_sub_tab != 0;
            let need_contacts = logged_in && (s.tg_rail_tab == 1 || mention_active);
            let need_notifs = logged_in && s.tg_rail_tab == 2;
            let need_shared_media = logged_in && s.tg_show_info;
            let need_chat_search_hits = logged_in && s.tg_chat_search_open;
            let need_global_search = logged_in && !s.tg_search_q.trim().is_empty();
            let need_members = logged_in && s.tg_members_modal.is_some();
            let need_active_members = logged_in && mention_active;
            let need_accounts = logged_in && s.tg_account_modal_open;
            TgSnap {
                pal: palette(&s.shell_settings.theme),
                api_configured: s.tg_api_configured,
                api_id: s.tg_api_id,
                logged_in,
                profile: s.tg_profile.clone(),
                auth_mode: s.tg_auth_mode,
                phone_step: s.tg_phone_step,
                twofa_hint: s.tg_2fa_hint.clone(),
                qr_b64: s.tg_qr_png_b64.clone(),
                qr_busy: s.tg_qr_busy,
                status_msg: s.tg_status_msg.clone(),
                busy: s.tg_busy,
                folders: if logged_in { s.tg_folders.clone() } else { Vec::new() },
                active_folder_id: s.tg_active_folder_id,
                dialogs: if logged_in { s.tg_dialogs.clone() } else { Vec::new() },
                active_peer: s.tg_active_peer,
                messages: if logged_in { s.tg_messages.clone() } else { Vec::new() },
                reply_to: s.tg_reply_to.clone(),
                edit_msg: s.tg_edit_msg.clone(),
                forward_msg: s.tg_forward_msg.clone(),
                deleted_msgs: if need_deleted { s.tg_deleted_msgs.clone() } else { Vec::new() },
                trashed_msgs: if need_trashed { s.tg_trashed_msgs.clone() } else { Vec::new() },
                deleted_count: s.tg_deleted_count,
                trash_count: s.tg_trash_count,
                trash_sub_tab: s.tg_trash_sub_tab,
                contacts: if need_contacts { s.tg_contacts.clone() } else { Vec::new() },
                notifs: if need_notifs { s.tg_notifs.clone() } else { Vec::new() },
                rail_tab: s.tg_rail_tab,
                show_info: s.tg_show_info,
                info_media_tab: s.tg_info_media_tab,
                shared_media: if need_shared_media { s.tg_shared_media.clone() } else { Vec::new() },
                show_archived: s.tg_show_archived,
                search_q: s.tg_search_q.clone(),
                emoji_open: s.tg_emoji_open,
                attach_open: s.tg_attach_menu_open,
                capture_open: s.tg_capture_menu_open,
                chat_search_open: s.tg_chat_search_open,
                chat_search_q: s.tg_chat_search_q.clone(),
                chat_search_hits: if need_chat_search_hits {
                    s.tg_chat_search_hits.clone()
                } else {
                    Vec::new()
                },
                chat_search_idx: s.tg_chat_search_idx,
                media_thumbs: if logged_in {
                    s.tg_media_thumbs.clone()
                } else {
                    HashMap::new()
                },
                avatars: if logged_in {
                    s.tg_avatars.clone()
                } else {
                    HashMap::new()
                },
                loading_older: s.tg_loading_older,
                typing_peers: if logged_in {
                    s.tg_typing_peers.clone()
                } else {
                    HashMap::new()
                },
                global_search_hits: if need_global_search {
                    s.tg_global_search_hits.clone()
                } else {
                    Vec::new()
                },
                global_search_busy: s.tg_global_search_busy,
                video_loading: if logged_in {
                    s.tg_video_loading.clone()
                } else {
                    HashSet::new()
                },
                jump_msg_id: s.tg_jump_msg_id,
                auto_translate_rooms: if logged_in {
                    s.auto_translate_rooms.clone()
                } else {
                    HashSet::new()
                },
                header_menu_open: s.tg_header_menu.is_some(),
                members_modal: s.tg_members_modal.clone(),
                members: if need_members { s.tg_members.clone() } else { Vec::new() },
                members_loading: s.tg_members_loading,
                leave_confirm: s.tg_leave_confirm.clone(),
                join_modal_open: s.tg_join_modal_open,
                join_busy: s.tg_join_busy,
                active_members: if need_active_members {
                    s.tg_active_members.clone()
                } else {
                    Vec::new()
                },
                bot_commands: if cmd_active { s.tg_bot_commands.clone() } else { Vec::new() },
                cmd_menu_open: s.tg_cmd_menu_open,
                accounts: if need_accounts { s.tg_accounts.clone() } else { Vec::new() },
                account_modal_open: s.tg_account_modal_open,
                account_pin_target: s.tg_account_pin_target.clone(),
                quick_replies: if cmd_active { s.quick_replies.clone() } else { Vec::new() },
                pending_attachments: if logged_in {
                    s.tg_pending_attachments.clone()
                } else {
                    Vec::new()
                },
            }
        };

        // Tự nạp nội dung cũ vào ô soạn thảo khi người dùng chọn "Chỉnh sửa tin nhắn" từ menu chuột phải.
        if let Some(ref em) = snap.edit_msg {
            let key = (em.peer_id, em.msg_id);
            if self.loaded_edit_key != Some(key) {
                self.loaded_edit_key = Some(key);
                let init_txt = em.text.clone();
                self.draft_input
                    .update(cx, |inp, cx| inp.set_value(init_txt, window, cx));
            }
        } else if self.loaded_edit_key.is_some() {
            self.loaded_edit_key = None;
        }

        if !snap.logged_in {
            return self.render_login_screen(
                snap.api_configured,
                snap.api_id,
                snap.auth_mode,
                snap.phone_step,
                snap.twofa_hint,
                snap.qr_b64,
                snap.qr_busy,
                snap.busy,
                snap.status_msg,
                snap.pal,
                cx,
            );
        }

        let tg = tg_theme(snap.pal);
        let folders_list: Vec<TelegramFolder> = if snap.folders.len() > 1 {
            snap.folders.clone()
        } else {
            vec![
                TelegramFolder {
                    id: 0,
                    title: "Tất cả".into(),
                    ..Default::default()
                },
                TelegramFolder {
                    id: -1,
                    title: "Chưa đọc".into(),
                    contacts: true,
                    non_contacts: true,
                    groups: true,
                    broadcasts: true,
                    bots: true,
                    exclude_read: true,
                    exclude_archived: true,
                    ..Default::default()
                },
                TelegramFolder {
                    id: -2,
                    title: "Cá nhân".into(),
                    contacts: true,
                    non_contacts: true,
                    exclude_archived: true,
                    ..Default::default()
                },
                TelegramFolder {
                    id: -3,
                    title: "Nhóm".into(),
                    groups: true,
                    broadcasts: true,
                    exclude_archived: true,
                    ..Default::default()
                },
            ]
        };
        let active_folder = folders_list
            .iter()
            .find(|f| f.id == snap.active_folder_id)
            .cloned()
            .unwrap_or_else(|| folders_list[0].clone());

        let archived_count = snap.dialogs.iter().filter(|d| d.is_archived).count();
        let q_low = snap.search_q.trim().to_lowercase();
        let filtered_dialogs: Vec<TelegramDialog> = snap
            .dialogs
            .iter()
            .filter(|d| {
                if !q_low.is_empty() {
                    return d.title.to_lowercase().contains(&q_low)
                        || d.username.to_lowercase().contains(&q_low)
                        || d.last_text.to_lowercase().contains(&q_low);
                }
                if snap.show_archived {
                    d.is_archived
                } else {
                    active_folder.matches(d)
                }
            })
            .cloned()
            .collect();

        let active_dialog = snap
            .active_peer
            .and_then(|pid| snap.dialogs.iter().find(|d| d.peer_id == pid).cloned());

        // --- Hàng lọc thư mục ngang đúng 1 dòng (viên thuốc tròn, cuộn ngang mượt nếu có nhiều thư mục) ---
        let mut folder_tabs = div()
            .id("tg-folder-tabs")
            .w_full()
            .px(px(10.0))
            .py(px(6.0))
            .border_b_1()
            .border_color(tg.border)
            .overflow_x_scroll()
            .flex()
            .flex_row()
            .items_center()
            .gap(px(4.0));

        for (idx, f) in folders_list.iter().enumerate() {
            let is_sel = snap.rail_tab == 0 && !snap.show_archived && f.id == active_folder.id;
            let fid = f.id;
            let unread_in_folder: i32 = snap
                .dialogs
                .iter()
                .filter(|d| !d.is_muted && f.matches(d))
                .map(|d| d.unread_count)
                .sum();
            let st_f = self.store.clone();
            let short_title: String = f.title.chars().take(14).collect();

            let mut chip = div()
                .id(("tg-folder-btn", idx))
                .flex_shrink_0()
                .px(px(9.0))
                .py(px(3.5))
                .rounded_full()
                .bg(if is_sel {
                    tg.accent
                } else {
                    tg.list_hover
                })
                .hover(|s| if is_sel { s } else { s.bg(hexa(tg.accent_rgb, 0.14)) })
                .cursor_pointer()
                .flex()
                .items_center()
                .gap(px(4.0))
                .on_click(move |_, _, cx| {
                    st_f.update(cx, |s, cx| {
                        s.tg_active_folder_id = fid;
                        s.tg_show_archived = false;
                        s.tg_rail_tab = 0;
                        cx.notify();
                    });
                })
                .child(
                    div()
                        .whitespace_nowrap()
                        .text_size(px(11.0))
                        .font_weight(if is_sel {
                            FontWeight::SEMIBOLD
                        } else {
                            FontWeight::MEDIUM
                        })
                        .text_color(if is_sel { tg.accent_ink } else { tg.muted })
                        .child(short_title),
                );
            if unread_in_folder > 0 {
                chip = chip.child(
                    div()
                        .min_w(px(16.0))
                        .h(px(16.0))
                        .px(px(4.0))
                        .rounded_full()
                        .bg(if is_sel {
                            hexa(0x000000, 0.22)
                        } else {
                            tg.accent
                        })
                        .flex()
                        .items_center()
                        .justify_center()
                        .text_size(px(9.5))
                        .font_weight(FontWeight::BOLD)
                        .text_color(tg.accent_ink)
                        .child(format!("{}", unread_in_folder.min(99))),
                );
            }
            folder_tabs = folder_tabs.child(chip);
        }

        // --- Vùng 2: Cột Danh sách hội thoại (308px) chuẩn Telegram Desktop PC ---
        let st_sync = self.store.clone();
        let st_arch = self.store.clone();
        let mut list_body = div()
            .id("tg-dialog-list")
            .track_scroll(&self.list_scroll)
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .flex()
            .flex_col();

        if archived_count > 0 && q_low.is_empty() {
            list_body = list_body.child(
                div()
                    .id("tg-archived-row")
                    .w_full()
                    .px(px(12.0))
                    .py(px(9.0))
                    .border_b_1()
                    .border_color(tg.border)
                    .bg(if snap.show_archived {
                        tg.list_active
                    } else {
                        gpui::transparent_black()
                    })
                    .hover(|s| s.bg(tg.list_hover))
                    .cursor_pointer()
                    .flex()
                    .items_center()
                    .gap(px(10.0))
                    .on_click(move |_, _, cx| {
                        st_arch.update(cx, |s, cx| {
                            s.tg_show_archived = !s.tg_show_archived;
                            s.tg_rail_tab = 0;
                            cx.notify();
                        });
                    })
                    .child(
                        div()
                            .size(px(36.0))
                            .rounded_full()
                            .bg(hexa(0x64748B, 0.25))
                            .flex()
                            .items_center()
                            .justify_center()
                            .child(icon(IconKind::Folder, 16.0, tg.muted)),
                    )
                    .child(
                        div()
                            .flex_1()
                            .text_size(px(13.0))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(if snap.show_archived {
                                tg.list_active_fg
                            } else {
                                tg.text
                            })
                            .child(format!("Lưu trữ ({archived_count})")),
                    ),
            );
        }

        if filtered_dialogs.is_empty() {
            list_body = list_body.child(
                div()
                    .p(px(20.0))
                    .text_size(px(12.5))
                    .text_color(tg.muted)
                    .child(if snap.busy {
                        "Đang đồng bộ danh sách cuộc trò chuyện từ Telegram…"
                    } else {
                        "Không có cuộc trò chuyện nào trong thư mục này."
                    }),
            );
        } else {
            for (i, d) in filtered_dialogs.iter().enumerate() {
                let is_active = snap.rail_tab == 0 && snap.active_peer == Some(d.peer_id);
                let pid = d.peer_id;
                let st_sel = self.store.clone();
                let st_rclick = self.store.clone();
                let auto_tr = snap.auto_translate_rooms.contains(&format!("tg:{pid}"));
                let title_fg = if is_active { tg.list_active_fg } else { tg.text };
                let sub_fg = tg.muted;

                let avatar_el = render_tg_avatar(
                    &self.store,
                    snap.avatars.get(&d.peer_id),
                    d.peer_id,
                    &d.title,
                    d.is_saved_messages,
                    d.is_group,
                    d.is_channel,
                    if is_active { tg.list_active } else { tg.list_bg },
                    46.0,
                    15.0,
                    cx,
                );

                let is_row_typing = snap.typing_peers.contains_key(&d.peer_id);
                let preview_line = if is_row_typing {
                    "… đang nhập tin nhắn".to_string()
                } else if !d.draft_text.is_empty() {
                    format!("Bản nháp: {}", d.draft_text)
                } else if d.is_group && !d.last_sender.is_empty() && !d.last_out {
                    format!("{}: {}", d.last_sender, d.last_text)
                } else if d.last_out && !d.last_text.is_empty() {
                    format!("Bạn: {}", d.last_text)
                } else {
                    d.last_text.clone()
                };

                let check_mark = if d.last_out && d.last_msg_id > 0 {
                    if d.last_read_outbox_id >= d.last_msg_id {
                        "✓✓ "
                    } else {
                        "✓ "
                    }
                } else {
                    ""
                };

                let row = div()
                    .id(("tg-dialog-row", i))
                    .w_full()
                    .px(px(10.0))
                    .py(px(8.0))
                    .bg(if is_active {
                        tg.list_active
                    } else {
                        gpui::transparent_black()
                    })
                    .hover(|s| if is_active { s } else { s.bg(tg.list_hover) })
                    .cursor_pointer()
                    .flex()
                    .items_center()
                    .gap(px(10.0))
                    .on_mouse_down(MouseButton::Right, move |ev: &MouseDownEvent, _, cx| {
                        cx.stop_propagation();
                        let pos = ev.position;
                        st_rclick.update(cx, |s, cx| {
                            s.tg_msg_menu = None;
                            s.tg_conv_menu = Some((pid, pos.x.into(), pos.y.into()));
                            cx.notify();
                        });
                    })
                    .on_click(move |_, _, cx| {
                        st_sel.update(cx, |s, _| {
                            s.tg_rail_tab = 0;
                        });
                        telegram_actions::select_dialog(st_sel.clone(), pid, cx);
                    })
                    .child(avatar_el)
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .gap(px(3.0))
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .justify_between()
                                    .gap(px(6.0))
                                    .child(
                                        div()
                                            .flex_1()
                                            .min_w_0()
                                            .overflow_hidden()
                                            .flex()
                                            .items_center()
                                            .gap(px(4.0))
                                            .when(d.is_channel, |el| {
                                                el.child(
                                                    div()
                                                        .flex_shrink_0()
                                                        .child(icon(IconKind::Bell, 12.0, sub_fg)),
                                                )
                                            })
                                            .when(d.is_group, |el| {
                                                el.child(
                                                    div()
                                                        .flex_shrink_0()
                                                        .child(icon(IconKind::Users, 12.0, sub_fg)),
                                                )
                                            })
                                            .child(
                                                div()
                                                    .flex_1()
                                                    .min_w_0()
                                                    .overflow_hidden()
                                                    .whitespace_nowrap()
                                                    .text_size(px(13.5))
                                                    .font_weight(FontWeight::SEMIBOLD)
                                                    .text_color(title_fg)
                                                    .truncate()
                                                    .child(crate::ui::common::single_line_text(&d.title)),
                                            )
                                            .when(auto_tr, |el| {
                                                el.child(
                                                    div()
                                                        .flex_shrink_0()
                                                        .child(icon(IconKind::Sparkles, 11.0, tg.accent_fg)),
                                                )
                                            })
                                            .when(d.is_muted, |el| {
                                                el.child(
                                                    div()
                                                        .flex_shrink_0()
                                                        .child(icon(IconKind::Mute, 11.0, sub_fg)),
                                                )
                                            }),
                                    )
                                    .child(
                                        div()
                                            .flex_shrink_0()
                                            .whitespace_nowrap()
                                            .text_size(px(11.0))
                                            .text_color(sub_fg)
                                            .child(format!(
                                                "{check_mark}{}",
                                                fmt_conv_time(d.last_ts)
                                            )),
                                    ),
                            )
                            .child(
                                div()
                                    .w_full()
                                    .min_w_0()
                                    .overflow_hidden()
                                    .flex()
                                    .items_center()
                                    .justify_between()
                                    .gap(px(6.0))
                                    .child(
                                        div()
                                            .flex_1()
                                            .min_w_0()
                                            .overflow_hidden()
                                            .whitespace_nowrap()
                                            .text_size(px(12.5))
                                            .text_color(if is_row_typing && !is_active {
                                                tg.accent_fg
                                            } else if !d.draft_text.is_empty() && !is_active {
                                                hex(0xEF4444)
                                            } else {
                                                sub_fg
                                            })
                                            .truncate()
                                            .child(crate::ui::common::single_line_text(&preview_line)),
                                    )
                                    .child(
                                        div()
                                            .flex_shrink_0()
                                            .flex()
                                            .items_center()
                                            .gap(px(4.0))
                                            .when(d.unread_mentions > 0, |el| {
                                                el.child(
                                                    div()
                                                        .size(px(18.0))
                                                        .rounded_full()
                                                        .bg(tg.accent)
                                                        .flex()
                                                        .items_center()
                                                        .justify_center()
                                                        .text_size(px(10.0))
                                                        .font_weight(FontWeight::BOLD)
                                                        .text_color(tg.accent_ink)
                                                        .child("@"),
                                                )
                                            })
                                            .when(d.unread_count > 0, |el| {
                                                el.child(
                                                    div()
                                                        .min_w(px(19.0))
                                                        .h(px(19.0))
                                                        .px(px(5.0))
                                                        .rounded_full()
                                                        .bg(if d.is_muted {
                                                            hexa(0x64748B, 0.55)
                                                        } else if is_active {
                                                            hex(0xFFFFFF)
                                                        } else {
                                                            tg.accent_fg
                                                        })
                                                        .flex()
                                                        .items_center()
                                                        .justify_center()
                                                        .text_size(px(10.5))
                                                        .font_weight(FontWeight::BOLD)
                                                        .text_color(if is_active && !d.is_muted {
                                                            tg.list_active
                                                        } else {
                                                            hex(0xFFFFFF)
                                                        })
                                                        .child(format!("{}", d.unread_count)),
                                                )
                                            })
                                            .when(d.is_pinned && d.unread_count == 0, |el| {
                                                el.child(icon(IconKind::Pin, 12.0, sub_fg))
                                            }),
                                    ),
                            ),
                    );
                list_body = list_body.child(row);
            }
        }

        // Khu vực Tìm kiếm tin nhắn toàn tài khoản (Global Search) khi người dùng đang gõ ô tìm kiếm cột trái
        if !q_low.is_empty() {
            let st_gsearch = self.store.clone();
            let q_exec = snap.search_q.clone();
            list_body = list_body.child(
                div()
                    .w_full()
                    .px(px(10.0))
                    .py(px(7.0))
                    .mt(px(4.0))
                    .border_t_1()
                    .border_color(tg.border)
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(6.0))
                    .child(
                        div()
                            .text_size(px(11.0))
                            .font_weight(FontWeight::BOLD)
                            .text_color(tg.muted)
                            .child(format!(
                                "TIN NHẮN TOÀN TÀI KHOẢN ({})",
                                snap.global_search_hits.len()
                            )),
                    )
                    .child(
                        div()
                            .id("tg-global-search-run")
                            .px(px(7.0))
                            .py(px(2.5))
                            .rounded(px(6.0))
                            .bg(hexa(tg.accent_rgb, 0.16))
                            .hover(|s| s.bg(hexa(tg.accent_rgb, 0.28)))
                            .cursor_pointer()
                            .text_size(px(10.5))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(tg.accent_fg)
                            .on_click(move |_, _, cx| {
                                telegram_actions::search_global_messages(
                                    st_gsearch.clone(),
                                    q_exec.clone(),
                                    cx,
                                );
                            })
                            .child(if snap.global_search_busy {
                                "Đang tìm…"
                            } else {
                                "Tìm máy chủ (Enter)"
                            }),
                    ),
            );
            if snap.global_search_hits.is_empty() {
                list_body = list_body.child(
                    div()
                        .px(px(12.0))
                        .py(px(8.0))
                        .text_size(px(11.5))
                        .text_color(tg.muted)
                        .child(if snap.global_search_busy {
                            "Đang tìm tin nhắn trên toàn tài khoản Telegram…"
                        } else {
                            "Nhấn Enter hoặc bấm «Tìm máy chủ» để tìm tin nhắn trên mọi phòng chat."
                        }),
                );
            } else {
                for (gi, hit) in snap.global_search_hits.iter().take(30).enumerate() {
                    let st_jump = self.store.clone();
                    let h_pid = hit.peer_id;
                    let h_mid = hit.msg_id;
                    let room_title = snap
                        .dialogs
                        .iter()
                        .find(|d| d.peer_id == h_pid)
                        .map(|d| d.title.clone())
                        .unwrap_or_else(|| format!("Phòng #{h_pid}"));
                    let snippet = if !hit.text.trim().is_empty() {
                        hit.text.clone()
                    } else if !hit.file_name.is_empty() {
                        format!("[Tệp] {}", hit.file_name)
                    } else {
                        format!("[{}]", hit.msg_type)
                    };
                    list_body = list_body.child(
                        div()
                            .id(("tg-gsearch-hit", gi))
                            .w_full()
                            .px(px(10.0))
                            .py(px(7.0))
                            .border_b_1()
                            .border_color(hexa(0x64748B, 0.12))
                            .hover(|s| s.bg(tg.list_hover))
                            .cursor_pointer()
                            .flex()
                            .flex_col()
                            .gap(px(2.0))
                            .on_click(move |_, _, cx| {
                                telegram_actions::select_dialog_and_jump(
                                    st_jump.clone(),
                                    h_pid,
                                    h_mid,
                                    cx,
                                );
                            })
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .justify_between()
                                    .gap(px(6.0))
                                    .child(
                                        div()
                                            .flex_1()
                                            .min_w_0()
                                            .text_size(px(12.5))
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(tg.text)
                                            .truncate()
                                            .child(room_title),
                                    )
                                    .child(
                                        div()
                                            .text_size(px(10.5))
                                            .text_color(tg.muted)
                                            .child(fmt_conv_time(hit.ts)),
                                    ),
                            )
                            .child(
                                div()
                                    .text_size(px(12.0))
                                    .text_color(tg.muted)
                                    .truncate()
                                    .child(snippet),
                            ),
                    );
                }
            }
        }

        let st_open_join_list = self.store.clone();
        let dialog_col = div()
            .w(px(316.0))
            .h_full()
            .flex_shrink_0()
            .bg(tg.list_bg)
            .border_r_1()
            .border_color(tg.border)
            .flex()
            .flex_col()
            .child(
                div()
                    .w_full()
                    .h(px(56.0))
                    .px(px(10.0))
                    .border_b_1()
                    .border_color(tg.border)
                    .flex()
                    .items_center()
                    .gap(px(6.0))
                    .child(
                        div()
                            .id("tg-menu-burger")
                            .size(px(32.0))
                            .rounded_full()
                            .bg(if self.menu_open {
                                hexa(tg.accent_rgb, 0.16)
                            } else {
                                gpui::transparent_black()
                            })
                            .flex_shrink_0()
                            .flex()
                            .items_center()
                            .justify_center()
                            .cursor_pointer()
                            .hover(|s| s.bg(tg.list_hover))
                            .tooltip(|w, cx| Tooltip::new("Menu Telegram").build(w, cx))
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.menu_open = !this.menu_open;
                                cx.notify();
                            }))
                            .child(icon(
                                IconKind::ListBullet,
                                16.5,
                                if self.menu_open { tg.accent_fg } else { tg.muted },
                            )),
                    )
                    .child(div().flex_1().min_w_0().child(Input::new(&self.search_input)))
                    .child(
                        div()
                            .id("tg-open-join-btn")
                            .size(px(32.0))
                            .rounded_full()
                            .bg(hexa(tg.accent_rgb, 0.16))
                            .hover(|s| s.bg(hexa(tg.accent_rgb, 0.25)))
                            .flex_shrink_0()
                            .flex()
                            .items_center()
                            .justify_center()
                            .cursor_pointer()
                            .text_size(px(16.0))
                            .font_weight(FontWeight::BOLD)
                            .text_color(tg.accent_fg)
                            .tooltip(|w, cx| {
                                Tooltip::new("Vào phòng bằng @username hoặc link t.me/...").build(w, cx)
                            })
                            .on_click(move |_, _, cx| {
                                st_open_join_list.update(cx, |s, cx| {
                                    s.tg_join_modal_open = true;
                                    cx.notify();
                                });
                            })
                            .child("+"),
                    )
                    .child(
                        div()
                            .id("tg-sync-dialogs-btn")
                            .size(px(32.0))
                            .rounded_full()
                            .flex_shrink_0()
                            .flex()
                            .items_center()
                            .justify_center()
                            .cursor_pointer()
                            .hover(|s| s.bg(tg.list_hover))
                            .tooltip(|w, cx| Tooltip::new("Đồng bộ Telegram").build(w, cx))
                            .on_click(move |_, _, cx| {
                                telegram_actions::sync_dialogs_and_folders(st_sync.clone(), cx);
                            })
                            .child(icon(IconKind::Sync, 15.0, tg.muted)),
                    ),
            )
            .child(folder_tabs)
            .child(list_body);

        // --- Vùng 3: Khung chính theo 4 Tab thanh công cụ Rail ---
        let center_el: AnyElement = if snap.rail_tab == 1 {
            // ==================== TAB 1: DANH BẠ TELEGRAM ====================
            let st_sync_ct = self.store.clone();
            let cq = self.contact_q.trim().to_lowercase();
            let filtered_contacts: Vec<TelegramContact> = snap
                .contacts
                .iter()
                .filter(|c| {
                    if cq.is_empty() {
                        true
                    } else {
                        c.display_name().to_lowercase().contains(&cq)
                            || c.username.to_lowercase().contains(&cq)
                            || c.phone.to_lowercase().contains(&cq)
                    }
                })
                .cloned()
                .collect();

            let mut ct_list = div()
                .id("tg-contacts-scroll")
                .flex_1()
                .min_h_0()
                .overflow_y_scroll()
                .p(px(16.0))
                .flex()
                .flex_col()
                .gap(px(6.0));

            if filtered_contacts.is_empty() {
                ct_list = ct_list.child(
                    div()
                        .p(px(20.0))
                        .rounded(px(12.0))
                        .bg(tg.header_bg)
                        .text_size(px(13.0))
                        .text_color(tg.muted)
                        .child(if snap.contacts.is_empty() {
                            "Chưa có danh bạ nào. Bấm \"Đồng bộ danh bạ\" ở góc trên để tải từ Telegram."
                        } else {
                            "Không tìm thấy liên hệ phù hợp."
                        }),
                );
            } else {
                for (i, c) in filtered_contacts.iter().enumerate() {
                    let st_open = self.store.clone();
                    let uid = c.user_id;
                    let sub = if !c.username.is_empty() && !c.phone.is_empty() {
                        format!("@{} · +{}", c.username, c.phone)
                    } else if !c.username.is_empty() {
                        format!("@{}", c.username)
                    } else if !c.phone.is_empty() {
                        format!("+{}", c.phone)
                    } else {
                        "Liên hệ Telegram".into()
                    };
                    ct_list = ct_list.child(
                        div()
                            .id(("tg-contact-row", i))
                            .w_full()
                            .px(px(12.0))
                            .py(px(9.0))
                            .rounded(px(10.0))
                            .bg(tg.header_bg)
                            .border_1()
                            .border_color(tg.border)
                            .hover(|s| s.bg(tg.list_hover))
                            .cursor_pointer()
                            .flex()
                            .items_center()
                            .gap(px(10.0))
                            .on_click(move |_, _, cx| {
                                st_open.update(cx, |s, _| s.tg_rail_tab = 0);
                                telegram_actions::select_dialog(st_open.clone(), uid, cx);
                            })
                            .child(render_tg_avatar(
                                &self.store,
                                snap.avatars.get(&uid),
                                uid,
                                &c.display_name(),
                                false,
                                false,
                                false,
                                tg.header_bg,
                                40.0,
                                14.0,
                                cx,
                            ))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .flex()
                                    .flex_col()
                                    .child(
                                        div()
                                            .text_size(px(13.5))
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(tg.text)
                                            .truncate()
                                            .child(c.display_name()),
                                    )
                                    .child(
                                        div()
                                            .text_size(px(11.5))
                                            .text_color(tg.muted)
                                            .truncate()
                                            .child(sub),
                                    ),
                            )
                            .child(
                                div()
                                    .px(px(10.0))
                                    .py(px(5.0))
                                    .rounded(px(8.0))
                                    .bg(hexa(tg.accent_rgb, 0.14))
                                    .text_size(px(11.5))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(tg.accent_fg)
                                    .child("Nhắn tin"),
                            ),
                    );
                }
            }

            div()
                .flex_1()
                .min_w_0()
                .h_full()
                .bg(tg.chat_bg)
                .flex()
                .flex_col()
                .child(
                    div()
                        .h(px(56.0))
                        .px(px(16.0))
                        .bg(tg.header_bg)
                        .border_b_1()
                        .border_color(tg.border)
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap(px(10.0))
                        .child(
                            div()
                                .text_size(px(14.5))
                                .font_weight(FontWeight::BOLD)
                                .text_color(tg.text)
                                .child(format!("Danh bạ Telegram ({})", snap.contacts.len())),
                        )
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap(px(8.0))
                                .child(div().w(px(220.0)).child(Input::new(&self.contact_search_input)))
                                .child(
                                    div()
                                        .id("tg-sync-contacts-btn")
                                        .px(px(12.0))
                                        .py(px(7.0))
                                        .rounded(px(8.0))
                                        .bg(tg.accent)
                                        .text_size(px(12.0))
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(tg.accent_ink)
                                        .cursor_pointer()
                                        .hover(|s| s.opacity(0.9))
                                        .on_click(move |_, _, cx| {
                                            telegram_actions::sync_contacts(st_sync_ct.clone(), cx);
                                        })
                                        .child("Đồng bộ danh bạ"),
                                ),
                        ),
                )
                .child(ct_list)
                .into_any_element()
        } else if snap.rail_tab == 2 {
            // ==================== TAB 2: THÔNG BÁO TELEGRAM ====================
            let st_clear = self.store.clone();
            let mut n_list = div()
                .id("tg-notifs-scroll")
                .flex_1()
                .min_h_0()
                .overflow_y_scroll()
                .p(px(16.0))
                .flex()
                .flex_col()
                .gap(px(8.0));

            if snap.notifs.is_empty() {
                n_list = n_list.child(
                    div()
                        .p(px(20.0))
                        .rounded(px(12.0))
                        .bg(tg.header_bg)
                        .text_size(px(13.0))
                        .text_color(tg.muted)
                        .child("Chưa có thông báo Telegram mới nào trong phiên làm việc này."),
                );
            } else {
                for (i, n) in snap.notifs.iter().enumerate() {
                    let st_jump = self.store.clone();
                    let pid = n.peer_id;
                    n_list = n_list.child(
                        div()
                            .id(("tg-notif-item", i))
                            .w_full()
                            .p(px(12.0))
                            .rounded(px(10.0))
                            .bg(tg.header_bg)
                            .border_1()
                            .border_color(tg.border)
                            .hover(|s| s.bg(tg.list_hover))
                            .cursor_pointer()
                            .flex()
                            .items_center()
                            .gap(px(10.0))
                            .on_click(move |_, _, cx| {
                                st_jump.update(cx, |s, _| {
                                    s.tg_rail_tab = 0;
                                    s.tg_unseen_notifs = 0;
                                });
                                telegram_actions::select_dialog(st_jump.clone(), pid, cx);
                            })
                            .child(render_tg_avatar(
                                &self.store,
                                snap.avatars.get(&pid),
                                pid,
                                &n.chat_title,
                                false,
                                false,
                                false,
                                tg.header_bg,
                                38.0,
                                13.0,
                                cx,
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
                                            .flex()
                                            .items_center()
                                            .justify_between()
                                            .child(
                                                div()
                                                    .text_size(px(13.0))
                                                    .font_weight(FontWeight::SEMIBOLD)
                                                    .text_color(tg.text)
                                                    .child(n.chat_title.clone()),
                                            )
                                            .child(
                                                div()
                                                    .text_size(px(11.0))
                                                    .text_color(tg.muted)
                                                    .child(fmt_conv_time(n.ts)),
                                            ),
                                    )
                                    .child(
                                        div()
                                            .text_size(px(12.5))
                                            .text_color(tg.muted)
                                            .truncate()
                                            .child(n.text.clone()),
                                    ),
                            ),
                    );
                }
            }

            div()
                .flex_1()
                .min_w_0()
                .h_full()
                .bg(tg.chat_bg)
                .flex()
                .flex_col()
                .child(
                    div()
                        .h(px(56.0))
                        .px(px(16.0))
                        .bg(tg.header_bg)
                        .border_b_1()
                        .border_color(tg.border)
                        .flex()
                        .items_center()
                        .justify_between()
                        .child(
                            div()
                                .text_size(px(14.5))
                                .font_weight(FontWeight::BOLD)
                                .text_color(tg.text)
                                .child(format!("Thông báo Telegram ({})", snap.notifs.len())),
                        )
                        .when(!snap.notifs.is_empty(), |el| {
                            el.child(
                                div()
                                    .id("tg-clear-notifs")
                                    .px(px(10.0))
                                    .py(px(6.0))
                                    .rounded(px(8.0))
                                    .bg(tg.list_hover)
                                    .text_size(px(12.0))
                                    .text_color(tg.text)
                                    .cursor_pointer()
                                    .on_click(move |_, _, cx| {
                                        st_clear.update(cx, |s, cx| {
                                            s.tg_notifs.clear();
                                            s.tg_unseen_notifs = 0;
                                            cx.notify();
                                        });
                                    })
                                    .child("Xoá danh sách thông báo"),
                            )
                        }),
                )
                .child(n_list)
                .into_any_element()
        } else if snap.rail_tab == 4 {
            // ==================== TAB 4: THU HỒI / XOÁ & THÙNG RÁC CỤC BỘ ====================
            let st_t0 = self.store.clone();
            let st_t1 = self.store.clone();
            let st_ref = self.store.clone();
            let mut body_list = div()
                .id("tg-del-list")
                .flex_1()
                .min_h_0()
                .overflow_y_scroll()
                .p(px(16.0))
                .flex()
                .flex_col()
                .gap(px(8.0));

            if snap.trash_sub_tab == 0 {
                if snap.deleted_msgs.is_empty() {
                    body_list = body_list.child(
                        div()
                            .p(px(20.0))
                            .rounded(px(12.0))
                            .bg(tg.header_bg)
                            .text_size(px(13.0))
                            .text_color(tg.muted)
                            .child("Chưa có tin nhắn Telegram nào bị xoá hoặc chỉnh sửa từ xa được ghi nhận."),
                    );
                } else {
                    for (i, m) in snap.deleted_msgs.iter().enumerate() {
                        let st_jump = self.store.clone();
                        let pid = m.peer_id;
                        let peer_title = snap
                            .dialogs
                            .iter()
                            .find(|d| d.peer_id == pid)
                            .map(|d| d.title.clone())
                            .unwrap_or_else(|| format!("Phòng #{pid}"));
                        let badge_txt = if m.deleted_remote {
                            "Bị xoá từ xa"
                        } else {
                            "Đã chỉnh sửa"
                        };
                        let badge_col = if m.deleted_remote {
                            hex(0xEF4444)
                        } else {
                            hex(0xF59E0B)
                        };
                        let orig = if !m.orig_text.is_empty() {
                            m.orig_text.clone()
                        } else {
                            m.text.clone()
                        };
                        body_list = body_list.child(
                            div()
                                .id(("tg-del-item", i))
                                .p(px(12.0))
                                .rounded(px(10.0))
                                .bg(tg.header_bg)
                                .border_1()
                                .border_color(tg.border)
                                .flex()
                                .flex_col()
                                .gap(px(5.0))
                                .child(
                                    div()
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
                                                        .text_size(px(12.5))
                                                        .font_weight(FontWeight::BOLD)
                                                        .text_color(tg.accent)
                                                        .child(format!(
                                                            "{} · {}",
                                                            peer_title,
                                                            if m.sender_name.is_empty() {
                                                                "Đối phương"
                                                            } else {
                                                                &m.sender_name
                                                            }
                                                        )),
                                                )
                                                .child(
                                                    div()
                                                        .px(px(6.0))
                                                        .py(px(1.5))
                                                        .rounded(px(6.0))
                                                        .bg(hexa(
                                                            if m.deleted_remote { 0xEF4444 } else { 0xF59E0B },
                                                            0.16,
                                                        ))
                                                        .text_size(px(10.5))
                                                        .font_weight(FontWeight::SEMIBOLD)
                                                        .text_color(badge_col)
                                                        .child(badge_txt),
                                                ),
                                        )
                                        .child(
                                            div()
                                                .flex()
                                                .items_center()
                                                .gap(px(8.0))
                                                .child(
                                                    div()
                                                        .text_size(px(11.0))
                                                        .text_color(tg.muted)
                                                        .child(fmt_conv_time(m.ts)),
                                                )
                                                .child(
                                                    div()
                                                        .id(("tg-del-open", i))
                                                        .px(px(8.0))
                                                        .py(px(3.0))
                                                        .rounded(px(6.0))
                                                        .bg(hexa(tg.accent_rgb, 0.14))
                                                        .text_size(px(11.0))
                                                        .text_color(tg.accent_fg)
                                                        .cursor_pointer()
                                                        .on_click(move |_, _, cx| {
                                                            st_jump.update(cx, |s, _| s.tg_rail_tab = 0);
                                                            telegram_actions::select_dialog(
                                                                st_jump.clone(),
                                                                pid,
                                                                cx,
                                                            );
                                                        })
                                                        .child("Mở chat"),
                                                ),
                                        ),
                                )
                                .child(
                                    div()
                                        .text_size(px(13.0))
                                        .text_color(tg.text)
                                        .whitespace_normal()
                                        .child(format!("Nội dung gốc: {orig}")),
                                )
                                .when(!m.deleted_remote && !m.orig_text.is_empty() && m.text != m.orig_text, |el| {
                                    el.child(
                                        div()
                                            .text_size(px(12.0))
                                            .text_color(tg.muted)
                                            .whitespace_normal()
                                            .child(format!("Đã sửa thành: {}", m.text)),
                                    )
                                }),
                        );
                    }
                }
            } else if snap.trashed_msgs.is_empty() {
                body_list = body_list.child(
                    div()
                        .p(px(20.0))
                        .rounded(px(12.0))
                        .bg(tg.header_bg)
                        .text_size(px(13.0))
                        .text_color(tg.muted)
                        .child("Thùng rác cục bộ trống. Các tin bạn chọn \"Xoá ở phía tôi\" sẽ được lưu an toàn tại đây."),
                );
            } else {
                for (i, m) in snap.trashed_msgs.iter().enumerate() {
                    let st_res = self.store.clone();
                    let st_prg = self.store.clone();
                    let pid = m.peer_id;
                    let mid = m.msg_id;
                    body_list = body_list.child(
                        div()
                            .id(("tg-trash-item", i))
                            .p(px(12.0))
                            .rounded(px(10.0))
                            .bg(tg.header_bg)
                            .border_1()
                            .border_color(tg.border)
                            .flex()
                            .flex_col()
                            .gap(px(6.0))
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .justify_between()
                                    .child(
                                        div()
                                            .text_size(px(12.5))
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(tg.accent)
                                            .child(format!(
                                                "{} · {}",
                                                m.sender_name,
                                                fmt_conv_time(m.ts)
                                            )),
                                    )
                                    .child(
                                        div()
                                            .flex()
                                            .items_center()
                                            .gap(px(6.0))
                                            .child(
                                                div()
                                                    .id(("tg-trash-restore", i))
                                                    .px(px(8.0))
                                                    .py(px(3.0))
                                                    .rounded(px(6.0))
                                                    .bg(hexa(tg.accent_rgb, 0.16))
                                                    .text_size(px(11.0))
                                                    .font_weight(FontWeight::SEMIBOLD)
                                                    .text_color(tg.accent_fg)
                                                    .cursor_pointer()
                                                    .on_click(move |_, _, cx| {
                                                        telegram_actions::restore_from_trash(
                                                            st_res.clone(),
                                                            pid,
                                                            mid,
                                                            cx,
                                                        );
                                                    })
                                                    .child("Khôi phục"),
                                            )
                                            .child(
                                                div()
                                                    .id(("tg-trash-purge", i))
                                                    .px(px(8.0))
                                                    .py(px(3.0))
                                                    .rounded(px(6.0))
                                                    .bg(hexa(0xEF4444, 0.15))
                                                    .text_size(px(11.0))
                                                    .font_weight(FontWeight::SEMIBOLD)
                                                    .text_color(hex(0xEF4444))
                                                    .cursor_pointer()
                                                    .on_click(move |_, _, cx| {
                                                        telegram_actions::purge_from_trash(
                                                            st_prg.clone(),
                                                            pid,
                                                            mid,
                                                            cx,
                                                        );
                                                    })
                                                    .child("Xoá vĩnh viễn"),
                                            ),
                                    ),
                            )
                            .child(
                                div()
                                    .text_size(px(13.0))
                                    .text_color(tg.text)
                                    .whitespace_normal()
                                    .child(m.text.clone()),
                            ),
                    );
                }
            }

            div()
                .flex_1()
                .min_w_0()
                .h_full()
                .bg(tg.chat_bg)
                .flex()
                .flex_col()
                .child(
                    div()
                        .h(px(56.0))
                        .px(px(16.0))
                        .bg(tg.header_bg)
                        .border_b_1()
                        .border_color(tg.border)
                        .flex()
                        .items_center()
                        .justify_between()
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap(px(8.0))
                                .child(
                                    div()
                                        .id("tg-trash-tab-0")
                                        .px(px(12.0))
                                        .py(px(6.0))
                                        .rounded(px(8.0))
                                        .bg(if snap.trash_sub_tab == 0 {
                                            hexa(tg.accent_rgb, 0.18)
                                        } else {
                                            gpui::transparent_black()
                                        })
                                        .text_size(px(12.5))
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(if snap.trash_sub_tab == 0 {
                                            tg.accent_fg
                                        } else {
                                            tg.muted
                                        })
                                        .cursor_pointer()
                                        .on_click(move |_, _, cx| {
                                            st_t0.update(cx, |s, cx| {
                                                s.tg_trash_sub_tab = 0;
                                                cx.notify();
                                            });
                                        })
                                        .child(format!(
                                            "Bị thu hồi / Chỉnh sửa ({})",
                                            snap.deleted_count
                                        )),
                                )
                                .child(
                                    div()
                                        .id("tg-trash-tab-1")
                                        .px(px(12.0))
                                        .py(px(6.0))
                                        .rounded(px(8.0))
                                        .bg(if snap.trash_sub_tab == 1 {
                                            hexa(tg.accent_rgb, 0.18)
                                        } else {
                                            gpui::transparent_black()
                                        })
                                        .text_size(px(12.5))
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(if snap.trash_sub_tab == 1 {
                                            tg.accent_fg
                                        } else {
                                            tg.muted
                                        })
                                        .cursor_pointer()
                                        .on_click(move |_, _, cx| {
                                            st_t1.update(cx, |s, cx| {
                                                s.tg_trash_sub_tab = 1;
                                                cx.notify();
                                            });
                                        })
                                        .child(format!("Thùng rác cục bộ ({})", snap.trash_count)),
                                ),
                        )
                        .child(
                            div()
                                .id("tg-trash-refresh")
                                .px(px(10.0))
                                .py(px(6.0))
                                .rounded(px(8.0))
                                .bg(tg.list_hover)
                                .text_size(px(12.0))
                                .text_color(tg.text)
                                .cursor_pointer()
                                .on_click(move |_, _, cx| {
                                    telegram_actions::refresh_deleted_and_trash(st_ref.clone(), cx);
                                })
                                .child("Làm mới"),
                        ),
                )
                .child(body_list)
                .into_any_element()
        } else if let Some(ref dlg) = active_dialog {
            // ==================== TAB 0: KHUNG CHAT TELEGRAM PC ====================
            let st_info = self.store.clone();
            let st_reload_msg = self.store.clone();
            let st_search_tog = self.store.clone();
            let st_auto_tr = self.store.clone();
            let st_hdr_more = self.store.clone();
            let active_pid = dlg.peer_id;
            let room_key = format!("tg:{active_pid}");
            let is_auto_tr = snap.auto_translate_rooms.contains(&room_key);

            let is_peer_typing = snap.typing_peers.contains_key(&dlg.peer_id);
            let is_peer_online = !is_peer_typing
                && !dlg.is_group
                && !dlg.is_channel
                && !dlg.is_saved_messages
                && dlg.status_text == "Trực tuyến";
            let subtitle = if is_peer_typing {
                "… đang nhập tin nhắn".to_string()
            } else if dlg.is_saved_messages {
                "Tin nhắn đã lưu cá nhân".to_string()
            } else if dlg.is_channel {
                if !dlg.username.is_empty() {
                    format!("Kênh · @{}", dlg.username)
                } else {
                    "Kênh Telegram".to_string()
                }
            } else if dlg.is_group {
                "Nhóm trò chuyện Telegram".to_string()
            } else if !dlg.status_text.is_empty() {
                dlg.status_text.clone()
            } else if !dlg.username.is_empty() {
                format!("@{}", dlg.username)
            } else {
                "Trò chuyện cá nhân".to_string()
            };

            let active_hit_id = snap
                .chat_search_hits
                .get(snap.chat_search_idx)
                .map(|m| m.msg_id)
                .or(snap.jump_msg_id);
            let pinned_msg = snap.messages.iter().rev().find(|m| m.pinned).cloned();

            // Xây danh sách dòng siêu nhẹ cho `gpui::list(ListState)` ảo hoá (đồng bộ Zalo & LINE),
            // gom tự động các ảnh cùng `grouped_id != 0` thành 1 bong bóng Album lưới chuẩn Telegram PC.
            let mut tg_rows: Vec<TgChatRow> = Vec::with_capacity(snap.messages.len() + 16);
            tg_rows.push(TgChatRow::TopPad);
            if !snap.messages.is_empty() {
                tg_rows.push(TgChatRow::LoadOlder);
            }
            let mut prev_day = (0i32, 0u8, 0u8);
            let mut active_hit_row_ix: Option<usize> = None;
            let mut msg_i = 0usize;
            while msg_i < snap.messages.len() {
                let m = &snap.messages[msg_i];
                let day = fmt_day_key(m.ts);
                if day != prev_day && day.0 > 0 {
                    prev_day = day;
                    tg_rows.push(TgChatRow::DaySep(fmt_day_label(m.ts)));
                }
                if m.msg_type == "photo" && m.grouped_id != 0 {
                    let gid = m.grouped_id;
                    let sid = m.sender_id;
                    let mut group = vec![msg_i];
                    let mut j = msg_i + 1;
                    while j < snap.messages.len()
                        && snap.messages[j].msg_type == "photo"
                        && snap.messages[j].grouped_id == gid
                        && snap.messages[j].sender_id == sid
                        && fmt_day_key(snap.messages[j].ts) == day
                    {
                        group.push(j);
                        j += 1;
                    }
                    if group.len() >= 2 {
                        if group
                            .iter()
                            .any(|&k| active_hit_id == Some(snap.messages[k].msg_id))
                        {
                            active_hit_row_ix = Some(tg_rows.len());
                        }
                        tg_rows.push(TgChatRow::AlbumGroup(group));
                        msg_i = j;
                        continue;
                    }
                }
                if active_hit_id == Some(m.msg_id) {
                    active_hit_row_ix = Some(tg_rows.len());
                }
                tg_rows.push(TgChatRow::Msg(msg_i));
                msg_i += 1;
            }
            tg_rows.push(TgChatRow::BottomPad);

            let cur_peer_opt = Some(dlg.peer_id);
            let peer_switched = self.prev_peer_id != cur_peer_opt;
            let first_msg_id = snap.messages.first().map(|m| m.msg_id).unwrap_or(0);
            let total_entries = tg_rows.len();
            let old_len = self.msg_list_state.item_count();
            let prepended_older = !peer_switched
                && first_msg_id != 0
                && self.prev_first_msg_id != 0
                && first_msg_id != self.prev_first_msg_id
                && total_entries > old_len
                && old_len > 2;

            if peer_switched || (self.prev_entry_count <= 3 && !snap.messages.is_empty()) {
                self.msg_list_state.reset(total_entries);
                self.msg_list_state.set_follow_mode(FollowMode::Tail);
                self.msg_list_state.scroll_to_end();
                self.msg_scrolled_up = false;
            } else if prepended_older {
                let was_following = self.msg_list_state.is_following_tail();
                let added = total_entries - old_len;
                let splice_at = 2usize.min(old_len);
                self.msg_list_state.splice(splice_at..splice_at, added);
                if was_following {
                    self.msg_list_state.set_follow_mode(FollowMode::Tail);
                    self.msg_list_state.scroll_to_end();
                } else {
                    let prev_id = self.prev_first_msg_id;
                    let anchor_ix = snap
                        .messages
                        .iter()
                        .position(|m| m.msg_id == prev_id)
                        .and_then(|t_idx| {
                            tg_rows.iter().position(|r| match r {
                                TgChatRow::Msg(i) => *i == t_idx,
                                TgChatRow::AlbumGroup(v) => v.contains(&t_idx),
                                _ => false,
                            })
                        })
                        .unwrap_or_else(|| (2 + added).min(total_entries.saturating_sub(1)));
                    self.msg_list_state.scroll_to(ListOffset {
                        item_ix: anchor_ix,
                        offset_in_item: px(0.0),
                    });
                }
            } else if total_entries != old_len {
                if self.msg_list_state.is_following_tail() {
                    self.msg_list_state.splice(0..old_len, total_entries);
                    self.msg_list_state.set_follow_mode(FollowMode::Tail);
                    self.msg_list_state.scroll_to_end();
                } else if total_entries > old_len && old_len > 0 {
                    let tail_start = old_len.saturating_sub(1);
                    let new_tail = total_entries - tail_start;
                    self.msg_list_state.splice(tail_start..old_len, new_tail);
                } else {
                    self.msg_list_state.splice(total_entries..old_len, 0);
                }
            }
            if active_hit_id != self.prev_search_hit_id {
                self.prev_search_hit_id = active_hit_id;
                if let Some(row_ix) = active_hit_row_ix {
                    self.msg_list_state.scroll_to_reveal_item(row_ix);
                }
            }
            self.prev_peer_id = cur_peer_opt;
            self.prev_entry_count = total_entries;
            self.prev_first_msg_id = first_msg_id;

            let tg_msgs_empty = snap.messages.is_empty();
            let tg_rows_rc = Rc::new(tg_rows);
            let tg_msgs_rc = Rc::new(snap.messages.clone());
            let tg_thumbs_rc = Rc::new(snap.media_thumbs.clone());
            let tg_vload_rc = Rc::new(snap.video_loading.clone());
            let tg_loading_older = snap.loading_older;
            let store_tg = self.store.clone();
            let pal_tg = snap.pal;
            let dlg_is_group = dlg.is_group;
            let dlg_last_read_outbox_id = dlg.last_read_outbox_id;

            let msg_vlist = list(self.msg_list_state.clone(), move |row_ix, _window, cx| {
                let Some(row) = tg_rows_rc.get(row_ix) else {
                    return div().into_any_element();
                };
                match row {
                    TgChatRow::TopPad => div().w_full().h(px(12.0)).into_any_element(),
                    TgChatRow::LoadOlder => {
                        let st_older = store_tg.clone();
                        div()
                            .w_full()
                            .px(px(16.0))
                            .py(px(6.0))
                            .flex()
                            .justify_center()
                            .child(
                                div()
                                    .id("tg-load-older-btn")
                                    .px(px(14.0))
                                    .py(px(5.0))
                                    .rounded_full()
                                    .bg(hexa(
                                        tg.accent_rgb,
                                        if pal_tg.is_dark { 0.22 } else { 0.14 },
                                    ))
                                    .border_1()
                                    .border_color(hexa(tg.accent_rgb, 0.35))
                                    .hover(|s| s.bg(hexa(tg.accent_rgb, 0.32)))
                                    .cursor_pointer()
                                    .text_size(px(11.5))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(if pal_tg.is_dark {
                                        hex(0x7DD3FC)
                                    } else {
                                        tg.accent_fg
                                    })
                                    .on_click(move |_, _, cx| {
                                        if !tg_loading_older {
                                            telegram_actions::load_older_messages(
                                                st_older.clone(),
                                                cx,
                                            );
                                        }
                                    })
                                    .child(if tg_loading_older {
                                        "Đang tải thêm tin nhắn cũ…"
                                    } else {
                                        "⬆ Tải thêm tin nhắn cũ hơn"
                                    }),
                            )
                            .into_any_element()
                    }
                    TgChatRow::BottomPad => div().w_full().h(px(14.0)).into_any_element(),
                    TgChatRow::DaySep(label) => div()
                        .w_full()
                        .px(px(16.0))
                        .py(px(6.0))
                        .flex()
                        .justify_center()
                        .child(
                            div()
                                .px(px(10.0))
                                .py(px(3.0))
                                .rounded_full()
                                .bg(hexa(0x000000, if pal_tg.is_dark { 0.35 } else { 0.14 }))
                                .text_size(px(11.0))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(hex(0xFFFFFF))
                                .child(label.clone()),
                        )
                        .into_any_element(),
                    TgChatRow::AlbumGroup(indices) => {
                        let Some(first_m) = indices.first().and_then(|&i| tg_msgs_rc.get(i)) else {
                            return div().into_any_element();
                        };
                        let last_m = indices
                            .last()
                            .and_then(|&i| tg_msgs_rc.get(i))
                            .unwrap_or(first_m);
                        let is_search_hit = indices.iter().any(|&i| {
                            tg_msgs_rc
                                .get(i)
                                .map(|m| active_hit_id == Some(m.msg_id))
                                .unwrap_or(false)
                        });
                        let count = indices.len();
                        let cols = if count == 2 || count == 4 { 2usize } else { 3usize };
                        let tile_w = if cols == 2 { 164.0 } else { 108.0 };
                        let tile_h = if cols == 2 { 148.0 } else { 108.0 };

                        let mut grid = div()
                            .w(px(if cols == 2 { 334.0 } else { 336.0 }))
                            .flex()
                            .flex_wrap()
                            .gap(px(4.0));

                        for &mi in indices {
                            let Some(pm) = tg_msgs_rc.get(mi) else {
                                continue;
                            };
                            let p_pid = pm.peer_id;
                            let p_mid = pm.msg_id;
                            let st_lb = store_tg.clone();
                            let st_rc = store_tg.clone();
                            let t_path = tg_thumbs_rc.get(&(p_pid, p_mid)).cloned().or_else(|| {
                                if !pm.media_path.is_empty() {
                                    let p = PathBuf::from(&pm.media_path);
                                    if p.exists() { Some(p) } else { None }
                                } else {
                                    None
                                }
                            });
                            let cell_inner = if let Some(ref p) = t_path {
                                let p_str = p.to_string_lossy();
                                if let Some(arc_img) = crate::ui::common::request_image_for_store(
                                    &store_tg, &p_str, 320, 0, cx,
                                ) {
                                    img(ImageSource::Render(arc_img))
                                        .w(px(tile_w))
                                        .h(px(tile_h))
                                        .object_fit(ObjectFit::Cover)
                                        .into_any_element()
                                } else {
                                    div()
                                        .w(px(tile_w))
                                        .h(px(tile_h))
                                        .bg(pal_tg.surface2)
                                        .flex()
                                        .items_center()
                                        .justify_center()
                                        .child(icon(IconKind::Image, 18.0, tg.muted))
                                        .into_any_element()
                                }
                            } else {
                                div()
                                    .w(px(tile_w))
                                    .h(px(tile_h))
                                    .bg(hexa(tg.accent_rgb, 0.14))
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .child(icon(IconKind::Image, 18.0, tg.accent_fg))
                                    .into_any_element()
                            };
                            grid = grid.child(
                                div()
                                    .id(("tg-album-tile", mi))
                                    .w(px(tile_w))
                                    .h(px(tile_h))
                                    .rounded(px(6.0))
                                    .overflow_hidden()
                                    .cursor_pointer()
                                    .on_mouse_down(
                                        MouseButton::Right,
                                        move |ev: &MouseDownEvent, _, cx| {
                                            cx.stop_propagation();
                                            let pos = ev.position;
                                            st_rc.update(cx, |s, cx| {
                                                s.tg_conv_menu = None;
                                                s.tg_msg_menu = Some((
                                                    p_pid,
                                                    p_mid,
                                                    pos.x.into(),
                                                    pos.y.into(),
                                                ));
                                                cx.notify();
                                            });
                                        },
                                    )
                                    .on_click(move |_, _, cx| {
                                        telegram_actions::open_media_lightbox(
                                            st_lb.clone(),
                                            p_pid,
                                            p_mid,
                                            false,
                                            cx,
                                        );
                                    })
                                    .child(cell_inner),
                            );
                        }

                        let caption_opt = indices.iter().find_map(|&mi| {
                            tg_msgs_rc.get(mi).and_then(|pm| {
                                let t = pm.text.trim();
                                if !t.is_empty() && t != "[Ảnh]" {
                                    Some((pm.peer_id, pm.msg_id, t.to_string()))
                                } else {
                                    None
                                }
                            })
                        });
                        let meta_str = format!(
                            "{} ảnh · {}{}",
                            count,
                            fmt_hm(last_m.ts),
                            if last_m.outgoing {
                                if dlg_last_read_outbox_id >= last_m.msg_id {
                                    " ✓✓"
                                } else {
                                    " ✓"
                                }
                            } else {
                                ""
                            }
                        );

                        let mut abub = div()
                            .id(("tg-album-bubble", row_ix))
                            .max_w(px(360.0))
                            .px(px(10.0))
                            .py(px(8.0))
                            .rounded(px(12.0))
                            .bg(if first_m.outgoing {
                                tg.bubble_out
                            } else {
                                tg.bubble_in
                            })
                            .border_1()
                            .border_color(if is_search_hit {
                                hex(0xF59E0B)
                            } else if first_m.outgoing {
                                tg.bubble_out_border
                            } else {
                                tg.border
                            })
                            .flex()
                            .flex_col()
                            .gap(px(5.0))
                            .when(
                                dlg_is_group && !first_m.outgoing && !first_m.sender_name.is_empty(),
                                |el| {
                                    el.child(
                                        div()
                                            .text_size(px(12.0))
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(tg_peer_color(first_m.sender_id))
                                            .child(first_m.sender_name.clone()),
                                    )
                                },
                            )
                            .child(grid);

                        if let Some((cpid, cmid, cap_txt)) = caption_opt {
                            abub = abub.child(
                                div()
                                    .text_size(px(13.0))
                                    .text_color(tg.text)
                                    .whitespace_normal()
                                    .child(cap_txt.clone()),
                            );
                            let tr_key = translate::tg_msg_key(cpid, cmid);
                            if let Some(tr_el) = translate::render_translation_box(
                                &store_tg,
                                &tr_key,
                                &cap_txt,
                                first_m.outgoing && pal_tg.is_dark,
                                pal_tg,
                                cx,
                            ) {
                                abub = abub.child(tr_el);
                            }
                        }

                        abub = abub.child(
                            div()
                                .w_full()
                                .flex()
                                .justify_end()
                                .text_size(px(10.5))
                                .text_color(tg.bubble_meta)
                                .child(meta_str),
                        );

                        div()
                            .w_full()
                            .px(px(16.0))
                            .py(px(2.5))
                            .flex()
                            .justify_start()
                            .when(first_m.outgoing, |el| el.justify_end())
                            .child(abub)
                            .into_any_element()
                    }
                    TgChatRow::Msg(idx_ref) => {
                        let idx = *idx_ref;
                        let Some(m) = tg_msgs_rc.get(idx) else {
                            return div().into_any_element();
                        };

                        // Tin nhắn hệ thống (Vào nhóm, Rời nhóm, Ghim tin nhắn, Đổi tên, Cuộc gọi...) -> thẻ viên thuốc căn giữa chuẩn Telegram PC
                        if m.msg_type == "service" {
                            return div()
                                .id(("tg-svc-msg", idx))
                                .w_full()
                                .px(px(16.0))
                                .py(px(4.0))
                                .flex()
                                .justify_center()
                                .child(
                                    div()
                                        .max_w(px(440.0))
                                        .px(px(12.0))
                                        .py(px(4.0))
                                        .rounded_full()
                                        .bg(hexa(
                                            0x000000,
                                            if pal_tg.is_dark { 0.42 } else { 0.18 },
                                        ))
                                        .text_size(px(11.5))
                                        .font_weight(FontWeight::MEDIUM)
                                        .text_color(hex(0xFFFFFF))
                                        .whitespace_normal()
                                        .child(format!("{} · {}", m.text, fmt_hm(m.ts))),
                                )
                                .into_any_element();
                        }

                        let is_search_hit = active_hit_id == Some(m.msg_id);
                        let is_photo = m.msg_type == "photo";
                        let is_sticker = m.msg_type == "sticker";
                        let is_video = m.msg_type == "video";
                        let is_voice = m.msg_type == "voice";
                        let is_file =
                            matches!(m.msg_type.as_str(), "document" | "audio");
                        let thumb_path: Option<PathBuf> = tg_thumbs_rc
                            .get(&(m.peer_id, m.msg_id))
                            .cloned()
                            .or_else(|| {
                                if !m.media_path.is_empty() && !is_video {
                                    let p = PathBuf::from(&m.media_path);
                                    if p.exists() { Some(p) } else { None }
                                } else {
                                    None
                                }
                            });

                        let st_rclick = store_tg.clone();
                        let m_pid = m.peer_id;
                        let m_id = m.msg_id;
                        let meta_str = format!(
                            "{}{}{}{}",
                            if m.pinned { "📌 " } else { "" },
                            if m.edited { "đã sửa · " } else { "" },
                            fmt_hm(m.ts),
                            if m.outgoing {
                                if dlg_last_read_outbox_id >= m.msg_id {
                                    " ✓✓"
                                } else {
                                    " ✓"
                                }
                            } else {
                                ""
                            }
                        );

                        let tr_key = translate::tg_msg_key(m.peer_id, m.msg_id);
                        let tr_box = translate::render_translation_box(
                            &store_tg,
                            &tr_key,
                            &m.text,
                            m.outgoing && pal_tg.is_dark,
                            pal_tg,
                            cx,
                        );

                        let mut bubble = div()
                            .id(("tg-msg-bubble", idx))
                            .max_w(px(490.0))
                            .px(px(if is_sticker { 4.0 } else { 11.0 }))
                            .py(px(if is_sticker { 4.0 } else { 7.0 }))
                            .rounded(px(12.0))
                            .bg(if is_sticker {
                                gpui::transparent_black()
                            } else if m.outgoing {
                                tg.bubble_out
                            } else {
                                tg.bubble_in
                            })
                            .border_1()
                            .border_color(if is_search_hit {
                                hex(0xF59E0B)
                            } else if is_sticker {
                                gpui::transparent_black()
                            } else if m.outgoing {
                                tg.bubble_out_border
                            } else {
                                tg.border
                            })
                            .flex()
                            .flex_col()
                            .gap(px(4.0))
                            .on_mouse_down(
                                MouseButton::Right,
                                move |ev: &MouseDownEvent, _, cx| {
                                    cx.stop_propagation();
                                    let pos = ev.position;
                                    st_rclick.update(cx, |s, cx| {
                                        s.tg_conv_menu = None;
                                        s.tg_msg_menu =
                                            Some((m_pid, m_id, pos.x.into(), pos.y.into()));
                                        cx.notify();
                                    });
                                },
                            )
                            .when(
                                dlg_is_group && !m.outgoing && !m.sender_name.is_empty(),
                                |el| {
                                    el.child(
                                        div()
                                            .text_size(px(12.0))
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(tg_peer_color(m.sender_id))
                                            .child(m.sender_name.clone()),
                                    )
                                },
                            )
                            .when(!m.forward_from.is_empty(), |el| {
                                el.child(
                                    div()
                                        .text_size(px(11.5))
                                        .font_weight(FontWeight::MEDIUM)
                                        .text_color(tg.accent)
                                        .child(format!("Chuyển tiếp từ {}", m.forward_from)),
                                )
                            })
                            .when(m.reply_to_id > 0, |el| {
                                let quoted = tg_msgs_rc
                                    .iter()
                                    .find(|x| x.msg_id == m.reply_to_id)
                                    .map(|x| x.text.clone())
                                    .unwrap_or_else(|| format!("Tin nhắn #{}", m.reply_to_id));
                                el.child(
                                    div()
                                        .pl(px(8.0))
                                        .py(px(2.0))
                                        .border_l_2()
                                        .border_color(tg.accent)
                                        .text_size(px(11.5))
                                        .text_color(tg.muted)
                                        .truncate()
                                        .child(quoted),
                                )
                            });

                        // Khối hiển thị Ảnh thu nhỏ (.jpg) trong bong bóng Telegram — bấm mở Lightbox nội bộ
                        if is_photo {
                            let st_dl = store_tg.clone();
                            let st_lb = store_tg.clone();
                            if let Some(ref p) = thumb_path {
                                bubble = bubble.child(
                                    div()
                                        .flex()
                                        .flex_col()
                                        .gap(px(4.0))
                                        .child(
                                            div()
                                                .id(("tg-photo-open", idx))
                                                .max_w(px(320.0))
                                                .max_h(px(260.0))
                                                .rounded(px(8.0))
                                                .overflow_hidden()
                                                .cursor_pointer()
                                                .on_click(move |_, _, cx| {
                                                    telegram_actions::open_media_lightbox(
                                                        st_lb.clone(),
                                                        m_pid,
                                                        m_id,
                                                        false,
                                                        cx,
                                                    );
                                                })
                                                .child({
                                                    let p_str = p.to_string_lossy();
                                                    if let Some(arc_img) =
                                                        crate::ui::common::request_image_for_store(
                                                            &store_tg,
                                                            &p_str,
                                                            420,
                                                            0,
                                                            cx,
                                                        )
                                                    {
                                                        img(ImageSource::Render(arc_img))
                                                            .max_w(px(320.0))
                                                            .max_h(px(260.0))
                                                            .object_fit(ObjectFit::Contain)
                                                            .into_any_element()
                                                    } else {
                                                        div()
                                                            .w(px(200.0))
                                                            .h(px(140.0))
                                                            .bg(pal_tg.surface2)
                                                            .flex()
                                                            .items_center()
                                                            .justify_center()
                                                            .child(icon(
                                                                IconKind::Image,
                                                                20.0,
                                                                tg.muted,
                                                            ))
                                                            .into_any_element()
                                                    }
                                                }),
                                        )
                                        .child(
                                            div()
                                                .id(("tg-photo-save-jpg", idx))
                                                .text_size(px(11.0))
                                                .text_color(tg.accent)
                                                .cursor_pointer()
                                                .hover(|s| s.underline())
                                                .on_click(move |_, _, cx| {
                                                    telegram_actions::download_and_save_media(
                                                        st_dl.clone(),
                                                        m_pid,
                                                        m_id,
                                                        true,
                                                        false,
                                                        cx,
                                                    );
                                                })
                                                .child("Lưu ảnh (.jpg)"),
                                        ),
                                );
                            } else {
                                bubble = bubble.child(
                                    div()
                                        .id(("tg-photo-fetch", idx))
                                        .px(px(10.0))
                                        .py(px(8.0))
                                        .rounded(px(8.0))
                                        .bg(hexa(tg.accent_rgb, 0.14))
                                        .cursor_pointer()
                                        .flex()
                                        .items_center()
                                        .gap(px(6.0))
                                        .on_click(move |_, _, cx| {
                                            telegram_actions::open_media_lightbox(
                                                st_lb.clone(),
                                                m_pid,
                                                m_id,
                                                false,
                                                cx,
                                            );
                                        })
                                        .child(icon(IconKind::Image, 15.0, tg.accent_fg))
                                        .child(
                                            div()
                                                .text_size(px(12.0))
                                                .text_color(tg.text)
                                                .child("Bấm để tải & xem ảnh Telegram"),
                                        ),
                                );
                            }
                        } else if is_sticker {
                            if let Some(ref p) = thumb_path {
                                let p_str = p.to_string_lossy();
                                if let Some(arc_img) = crate::ui::common::request_image_for_store(
                                    &store_tg, &p_str, 220, 0, cx,
                                ) {
                                    bubble = bubble.child(
                                        img(ImageSource::Render(arc_img))
                                            .max_w(px(164.0))
                                            .max_h(px(164.0))
                                            .object_fit(ObjectFit::Contain),
                                    );
                                } else {
                                    bubble = bubble.child(
                                        div()
                                            .size(px(120.0))
                                            .flex()
                                            .items_center()
                                            .justify_center()
                                            .text_size(px(40.0))
                                            .child(
                                                m.text
                                                    .replace("[Nhãn dán]", "")
                                                    .trim()
                                                    .to_string(),
                                            ),
                                    );
                                }
                            } else {
                                let alt = m.text.replace("[Nhãn dán]", "").trim().to_string();
                                bubble = bubble.child(
                                    div()
                                        .px(px(10.0))
                                        .py(px(6.0))
                                        .text_size(px(44.0))
                                        .child(if alt.is_empty() { "🏷️".into() } else { alt }),
                                );
                            }
                        } else if is_video {
                            let st_vplay = store_tg.clone();
                            let st_vsave = store_tg.clone();
                            let is_vload = tg_vload_rc.contains(&(m_pid, m_id));
                            let fname = if !m.file_name.is_empty() {
                                m.file_name.clone()
                            } else {
                                "Video Telegram".into()
                            };
                            let fsize = fmt_bytes(m.file_size);
                            let poster = if let Some(ref p) = thumb_path {
                                let p_str = p.to_string_lossy();
                                if let Some(arc_img) = crate::ui::common::request_image_for_store(
                                    &store_tg, &p_str, 420, 0, cx,
                                ) {
                                    img(ImageSource::Render(arc_img))
                                        .w(px(280.0))
                                        .h(px(176.0))
                                        .object_fit(ObjectFit::Cover)
                                        .into_any_element()
                                } else {
                                    div()
                                        .w(px(280.0))
                                        .h(px(176.0))
                                        .bg(hex(0x0F172A))
                                        .into_any_element()
                                }
                            } else {
                                div()
                                    .w(px(280.0))
                                    .h(px(176.0))
                                    .bg(hex(0x0F172A))
                                    .into_any_element()
                            };
                            bubble = bubble.child(
                                div()
                                    .flex()
                                    .flex_col()
                                    .gap(px(4.0))
                                    .child(
                                        div()
                                            .id(("tg-video-play", idx))
                                            .relative()
                                            .w(px(280.0))
                                            .h(px(176.0))
                                            .rounded(px(8.0))
                                            .overflow_hidden()
                                            .cursor_pointer()
                                            .on_click(move |_, _, cx| {
                                                telegram_actions::open_media_lightbox(
                                                    st_vplay.clone(),
                                                    m_pid,
                                                    m_id,
                                                    true,
                                                    cx,
                                                );
                                            })
                                            .child(poster)
                                            .child(
                                                div()
                                                    .absolute()
                                                    .inset_0()
                                                    .bg(hexa(0x000000, 0.28))
                                                    .flex()
                                                    .items_center()
                                                    .justify_center()
                                                    .child(
                                                        div()
                                                            .px(px(14.0))
                                                            .py(px(8.0))
                                                            .rounded_full()
                                                            .bg(hexa(0x000000, 0.68))
                                                            .text_size(px(13.0))
                                                            .font_weight(FontWeight::BOLD)
                                                            .text_color(hex(0xFFFFFF))
                                                            .child(if is_vload {
                                                                "Đang tải video…"
                                                            } else {
                                                                "▶ Phát video"
                                                            }),
                                                    ),
                                            ),
                                    )
                                    .child(
                                        div()
                                            .w(px(280.0))
                                            .flex()
                                            .items_center()
                                            .justify_between()
                                            .gap(px(6.0))
                                            .child(
                                                div()
                                                    .flex_1()
                                                    .min_w_0()
                                                    .text_size(px(11.0))
                                                    .text_color(tg.muted)
                                                    .truncate()
                                                    .child(if fsize.is_empty() {
                                                        fname
                                                    } else {
                                                        format!("{fname} · {fsize}")
                                                    }),
                                            )
                                            .child(
                                                div()
                                                    .id(("tg-video-save", idx))
                                                    .text_size(px(11.0))
                                                    .text_color(tg.accent)
                                                    .cursor_pointer()
                                                    .hover(|s| s.underline())
                                                    .on_click(move |_, _, cx| {
                                                        telegram_actions::download_and_save_media(
                                                            st_vsave.clone(),
                                                            m_pid,
                                                            m_id,
                                                            false,
                                                            false,
                                                            cx,
                                                        );
                                                    })
                                                    .child("Lưu"),
                                            ),
                                    ),
                            );
                        } else if is_voice {
                            let st_vp = store_tg.clone();
                            let st_vs = store_tg.clone();
                            let vkey = format!("tg-voice:{m_pid}:{m_id}");
                            let (is_playing, elapsed_ms) = {
                                let s = store_tg.read(cx);
                                let p = s.playing_voice_url.as_deref() == Some(vkey.as_str());
                                let el = if p {
                                    s.playing_voice_started_at
                                        .map(|t| t.elapsed().as_millis() as u64)
                                        .unwrap_or(0)
                                } else {
                                    0
                                };
                                (p, el)
                            };
                            let active_bars = if is_playing {
                                ((elapsed_ms / 220) % 14 + 1) as usize
                            } else {
                                0
                            };
                            let mut wave = div().flex().items_center().gap(px(2.5)).h(px(22.0));
                            let pattern: [f32; 14] = [
                                6.0, 13.0, 18.0, 10.0, 16.0, 20.0, 12.0, 17.0, 9.0, 15.0, 19.0,
                                11.0, 13.0, 7.0,
                            ];
                            for (bi, bh) in pattern.iter().enumerate() {
                                let lit = is_playing && bi < active_bars;
                                wave = wave.child(
                                    div()
                                        .w(px(2.5))
                                        .h(px(*bh))
                                        .rounded_full()
                                        .bg(if lit {
                                            tg.accent_fg
                                        } else {
                                            hexa(tg.accent_rgb, 0.35)
                                        }),
                                );
                            }
                            bubble = bubble.child(
                                div()
                                    .w(px(268.0))
                                    .p(px(7.0))
                                    .rounded(px(9.0))
                                    .bg(hexa(0x000000, if pal_tg.is_dark { 0.2 } else { 0.04 }))
                                    .flex()
                                    .items_center()
                                    .gap(px(9.0))
                                    .child(
                                        div()
                                            .id(("tg-voice-play", idx))
                                            .size(px(34.0))
                                            .rounded_full()
                                            .bg(tg.accent)
                                            .hover(|s| s.opacity(0.9))
                                            .flex_shrink_0()
                                            .flex()
                                            .items_center()
                                            .justify_center()
                                            .cursor_pointer()
                                            .on_click(move |_, _, cx| {
                                                telegram_actions::play_voice_message(
                                                    st_vp.clone(),
                                                    m_pid,
                                                    m_id,
                                                    cx,
                                                );
                                            })
                                            .child(icon(
                                                if is_playing {
                                                    IconKind::Pause
                                                } else {
                                                    IconKind::Play
                                                },
                                                14.5,
                                                hex(0xFFFFFF),
                                            )),
                                    )
                                    .child(
                                        div()
                                            .flex_1()
                                            .min_w_0()
                                            .flex()
                                            .flex_col()
                                            .gap(px(3.0))
                                            .child(wave)
                                            .child(
                                                div()
                                                    .text_size(px(10.5))
                                                    .text_color(tg.muted)
                                                    .child(if is_playing {
                                                        format!(
                                                            "Đang phát · {}",
                                                            crate::system::voice_recorder::format_rec_timer(elapsed_ms)
                                                        )
                                                    } else {
                                                        let sz = fmt_bytes(m.file_size);
                                                        if sz.is_empty() {
                                                            "Tin nhắn thoại".into()
                                                        } else {
                                                            format!("Tin nhắn thoại · {sz}")
                                                        }
                                                    }),
                                            ),
                                    )
                                    .child(
                                        div()
                                            .id(("tg-voice-save", idx))
                                            .px(px(6.0))
                                            .py(px(3.5))
                                            .rounded(px(6.0))
                                            .bg(hexa(0x64748B, 0.2))
                                            .text_size(px(10.5))
                                            .text_color(tg.text)
                                            .cursor_pointer()
                                            .on_click(move |_, _, cx| {
                                                telegram_actions::download_and_save_media(
                                                    st_vs.clone(),
                                                    m_pid,
                                                    m_id,
                                                    false,
                                                    false,
                                                    cx,
                                                );
                                            })
                                            .child("Lưu"),
                                    ),
                            );
                        } else if is_file {
                            let st_open = store_tg.clone();
                            let st_save = store_tg.clone();
                            let fname = if !m.file_name.is_empty() {
                                m.file_name.clone()
                            } else {
                                match m.msg_type.as_str() {
                                    "video" => "Video Telegram".into(),
                                    "voice" => "Tin nhắn thoại".into(),
                                    "audio" => "Tệp âm thanh".into(),
                                    _ => "Tệp đính kèm".into(),
                                }
                            };
                            let fsize = fmt_bytes(m.file_size);
                            bubble = bubble.child(
                                div()
                                    .w_full()
                                    .p(px(8.0))
                                    .rounded(px(8.0))
                                    .bg(hexa(0x000000, if pal_tg.is_dark { 0.2 } else { 0.05 }))
                                    .flex()
                                    .items_center()
                                    .gap(px(8.0))
                                    .child(
                                        div()
                                            .size(px(34.0))
                                            .rounded_full()
                                            .bg(hexa(tg.accent_rgb, 0.18))
                                            .flex_shrink_0()
                                            .flex()
                                            .items_center()
                                            .justify_center()
                                            .child(icon(
                                                if m.msg_type == "video" {
                                                    IconKind::Video
                                                } else {
                                                    IconKind::File
                                                },
                                                17.0,
                                                tg.accent_fg,
                                            )),
                                    )
                                    .child(
                                        div()
                                            .flex_1()
                                            .min_w_0()
                                            .flex()
                                            .flex_col()
                                            .child(
                                                div()
                                                    .text_size(px(12.5))
                                                    .font_weight(FontWeight::SEMIBOLD)
                                                    .text_color(tg.text)
                                                    .truncate()
                                                    .child(fname),
                                            )
                                            .when(!fsize.is_empty(), |el| {
                                                el.child(
                                                    div()
                                                        .text_size(px(10.5))
                                                        .text_color(tg.muted)
                                                        .child(fsize),
                                                )
                                            }),
                                    )
                                    .child(
                                        div()
                                            .id(("tg-file-open", idx))
                                            .px(px(7.0))
                                            .py(px(4.0))
                                            .rounded(px(6.0))
                                            .bg(hexa(tg.accent_rgb, 0.16))
                                            .text_size(px(11.0))
                                            .text_color(tg.accent_fg)
                                            .cursor_pointer()
                                            .on_click(move |_, _, cx| {
                                                telegram_actions::download_and_save_media(
                                                    st_open.clone(),
                                                    m_pid,
                                                    m_id,
                                                    false,
                                                    true,
                                                    cx,
                                                );
                                            })
                                            .child("Mở"),
                                    )
                                    .child(
                                        div()
                                            .id(("tg-file-save", idx))
                                            .px(px(7.0))
                                            .py(px(4.0))
                                            .rounded(px(6.0))
                                            .bg(hexa(0x64748B, 0.2))
                                            .text_size(px(11.0))
                                            .text_color(tg.text)
                                            .cursor_pointer()
                                            .on_click(move |_, _, cx| {
                                                telegram_actions::download_and_save_media(
                                                    st_save.clone(),
                                                    m_pid,
                                                    m_id,
                                                    false,
                                                    false,
                                                    cx,
                                                );
                                            })
                                            .child("Lưu"),
                                    ),
                            );
                        }

                        // Nội dung văn bản
                        let show_text = !is_sticker
                            && !m.text.trim().is_empty()
                            && !(is_photo && m.text.trim() == "[Ảnh]")
                            && !(is_video && m.text.trim() == "[Video]")
                            && !(is_voice && m.text.trim() == "[Tin nhắn thoại]");
                        if show_text {
                            let is_sp_revealed = store_tg
                                .read(cx)
                                .tg_revealed_spoilers
                                .contains(&(m_pid, m_id));
                            bubble = bubble.child(render_tg_rich_text(
                                m_pid,
                                m_id,
                                &m.text,
                                &m.entities_json,
                                is_sp_revealed,
                                store_tg.clone(),
                                tg,
                            ));
                        }

                        // Liên kết (kể cả link ẩn TextUrl), lệnh `/command`, `@username`, `#hashtag` bấm trực tiếp được trong bảng chat!
                        let interactives = extract_msg_interactives(m);
                        let has_interactives = !interactives.links.is_empty()
                            || !interactives.commands.is_empty()
                            || !interactives.mentions.is_empty()
                            || !interactives.hashtags.is_empty();
                        if has_interactives {
                            let mut chip_row = div()
                                .w_full()
                                .mt(px(2.0))
                                .flex()
                                .flex_wrap()
                                .items_center()
                                .gap(px(5.0));

                            for (li, lk) in interactives.links.iter().take(6).enumerate() {
                                let st_lk = store_tg.clone();
                                let url_go = lk.url.clone();
                                let short_lbl: String = lk.label.chars().take(36).collect();
                                let is_tme = lk.url.to_ascii_lowercase().contains("t.me/")
                                    || lk.url.to_ascii_lowercase().contains("telegram.me/");
                                chip_row = chip_row.child(
                                    div()
                                        .id(gpui::SharedString::from(format!(
                                            "tg-msg-link-{idx}-{li}"
                                        )))
                                        .px(px(8.0))
                                        .py(px(3.5))
                                        .rounded(px(7.0))
                                        .bg(hexa(
                                            tg.accent_rgb,
                                            if pal_tg.is_dark { 0.24 } else { 0.14 },
                                        ))
                                        .border_1()
                                        .border_color(hexa(tg.accent_rgb, 0.35))
                                        .hover(|s| s.bg(hexa(tg.accent_rgb, 0.34)))
                                        .cursor_pointer()
                                        .flex()
                                        .items_center()
                                        .gap(px(4.0))
                                        .on_mouse_down(MouseButton::Left, |_, _, cx| {
                                            cx.stop_propagation()
                                        })
                                        .on_click(move |_, _, cx| {
                                            cx.stop_propagation();
                                            telegram_actions::open_link_or_tme(
                                                st_lk.clone(),
                                                url_go.clone(),
                                                cx,
                                            );
                                        })
                                        .child(icon(
                                            if is_tme {
                                                IconKind::Send
                                            } else {
                                                IconKind::ExternalLink
                                            },
                                            11.5,
                                            tg.accent_fg,
                                        ))
                                        .child(
                                            div()
                                                .text_size(px(11.5))
                                                .font_weight(FontWeight::MEDIUM)
                                                .text_color(if pal_tg.is_dark {
                                                    hex(0x7DD3FC)
                                                } else {
                                                    hex(0x0369A1)
                                                })
                                                .child(short_lbl),
                                        ),
                                );
                            }

                            for (ci, cmd) in interactives.commands.iter().take(8).enumerate() {
                                let st_cmd = store_tg.clone();
                                let cmd_go = cmd.clone();
                                chip_row = chip_row.child(
                                    div()
                                        .id(gpui::SharedString::from(format!(
                                            "tg-msg-cmd-{idx}-{ci}"
                                        )))
                                        .px(px(8.0))
                                        .py(px(3.0))
                                        .rounded(px(7.0))
                                        .bg(hexa(
                                            0x22C55E,
                                            if pal_tg.is_dark { 0.22 } else { 0.14 },
                                        ))
                                        .border_1()
                                        .border_color(hexa(0x22C55E, 0.38))
                                        .hover(|s| s.bg(hexa(0x22C55E, 0.34)))
                                        .cursor_pointer()
                                        .text_size(px(11.5))
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(if pal_tg.is_dark {
                                            hex(0x86EFAC)
                                        } else {
                                            hex(0x15803D)
                                        })
                                        .on_mouse_down(MouseButton::Left, |_, _, cx| {
                                            cx.stop_propagation()
                                        })
                                        .on_click(move |_, _, cx| {
                                            cx.stop_propagation();
                                            telegram_actions::send_text_message(
                                                st_cmd.clone(),
                                                cmd_go.clone(),
                                                cx,
                                            );
                                        })
                                        .child(cmd.clone()),
                                );
                            }

                            for (mi_idx, men) in interactives.mentions.iter().take(6).enumerate() {
                                let st_men = store_tg.clone();
                                let men_go = men.clone();
                                chip_row = chip_row.child(
                                    div()
                                        .id(gpui::SharedString::from(format!(
                                            "tg-msg-men-{idx}-{mi_idx}"
                                        )))
                                        .px(px(7.0))
                                        .py(px(3.0))
                                        .rounded(px(7.0))
                                        .bg(hexa(tg.accent_rgb, 0.16))
                                        .hover(|s| s.bg(hexa(tg.accent_rgb, 0.28)))
                                        .cursor_pointer()
                                        .text_size(px(11.5))
                                        .font_weight(FontWeight::MEDIUM)
                                        .text_color(if pal_tg.is_dark {
                                            hex(0x7DD3FC)
                                        } else {
                                            tg.accent_fg
                                        })
                                        .on_mouse_down(MouseButton::Left, |_, _, cx| {
                                            cx.stop_propagation()
                                        })
                                        .on_click(move |_, _, cx| {
                                            cx.stop_propagation();
                                            telegram_actions::join_or_open_room(
                                                st_men.clone(),
                                                men_go.clone(),
                                                false,
                                                cx,
                                            );
                                        })
                                        .child(men.clone()),
                                );
                            }

                            for (hi, tag) in interactives.hashtags.iter().take(5).enumerate() {
                                let st_tag = store_tg.clone();
                                let tag_go = tag.clone();
                                chip_row = chip_row.child(
                                    div()
                                        .id(gpui::SharedString::from(format!(
                                            "tg-msg-tag-{idx}-{hi}"
                                        )))
                                        .px(px(7.0))
                                        .py(px(3.0))
                                        .rounded(px(7.0))
                                        .bg(hexa(0xA855F7, 0.16))
                                        .hover(|s| s.bg(hexa(0xA855F7, 0.28)))
                                        .cursor_pointer()
                                        .text_size(px(11.5))
                                        .text_color(if pal_tg.is_dark {
                                            hex(0xD8B4FE)
                                        } else {
                                            hex(0x7E22CE)
                                        })
                                        .on_mouse_down(MouseButton::Left, |_, _, cx| {
                                            cx.stop_propagation()
                                        })
                                        .on_click(move |_, _, cx| {
                                            cx.stop_propagation();
                                            st_tag.update(cx, |s, cx| {
                                                s.tg_chat_search_open = true;
                                                s.tg_chat_search_q = tag_go.clone();
                                                cx.notify();
                                            });
                                            telegram_actions::search_in_active_chat(
                                                st_tag.clone(),
                                                tag_go.clone(),
                                                cx,
                                            );
                                        })
                                        .child(tag.clone()),
                                );
                            }

                            bubble = bubble.child(chip_row);
                        }

                        // Khối Dịch tự động (nếu đã bấm Dịch hoặc bật Tự động dịch phòng)
                        if let Some(tr_el) = tr_box {
                            bubble = bubble.child(tr_el);
                        }

                        // Nút bấm Inline Keyboard của Bot Telegram (nếu tin nhắn có đính kèm reply_markup)
                        let (inline_rows, _) = parse_msg_buttons(m);
                        if !inline_rows.is_empty() {
                            let mut kb_box = div()
                                .w_full()
                                .mt(px(4.0))
                                .flex()
                                .flex_col()
                                .gap(px(4.0));
                            for (ri, brow) in inline_rows.iter().enumerate() {
                                let mut row_div =
                                    div().w_full().flex().items_center().gap(px(4.0));
                                for (bi, btn) in brow.iter().enumerate() {
                                    let st_btn = store_tg.clone();
                                    let btn_clone = btn.clone();
                                    let is_url = btn.kind == "url";
                                    row_div = row_div.child(
                                        div()
                                            .id(gpui::SharedString::from(format!(
                                                "tg-ibtn-{idx}-{ri}-{bi}"
                                            )))
                                            .flex_1()
                                            .min_w_0()
                                            .px(px(8.0))
                                            .py(px(6.0))
                                            .rounded(px(8.0))
                                            .bg(hexa(
                                                tg.accent_rgb,
                                                if pal_tg.is_dark { 0.25 } else { 0.14 },
                                            ))
                                            .border_1()
                                            .border_color(hexa(tg.accent_rgb, 0.35))
                                            .hover(|s| s.bg(hexa(tg.accent_rgb, 0.38)))
                                            .cursor_pointer()
                                            .flex()
                                            .items_center()
                                            .justify_center()
                                            .gap(px(4.0))
                                            .on_mouse_down(MouseButton::Left, |_, _, cx| {
                                                cx.stop_propagation();
                                            })
                                            .on_click(move |_, _, cx| {
                                                cx.stop_propagation();
                                                telegram_actions::press_bot_button(
                                                    st_btn.clone(),
                                                    m_pid,
                                                    m_id,
                                                    btn_clone.clone(),
                                                    cx,
                                                );
                                            })
                                            .child(
                                                div()
                                                    .text_size(px(12.0))
                                                    .font_weight(FontWeight::SEMIBOLD)
                                                    .text_color(if pal_tg.is_dark {
                                                        hex(0xFFFFFF)
                                                    } else {
                                                        hex(0x0369A1)
                                                    })
                                                    .truncate()
                                                    .child(btn.text.clone()),
                                            )
                                            .when(is_url, |el| {
                                                el.child(icon(
                                                    IconKind::ExternalLink,
                                                    11.0,
                                                    tg.accent_fg,
                                                ))
                                            }),
                                    );
                                }
                                kb_box = kb_box.child(row_div);
                            }
                            bubble = bubble.child(kb_box);
                        }

                        // Dải cảm xúc (Reactions) & thời gian
                        let mut bottom_row = div()
                            .w_full()
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap(px(8.0));
                        if !m.reactions.trim().is_empty() {
                            bottom_row = bottom_row.child(
                                div()
                                    .px(px(6.0))
                                    .py(px(1.5))
                                    .rounded_full()
                                    .bg(hexa(tg.accent_rgb, 0.16))
                                    .text_size(px(11.5))
                                    .text_color(tg.text)
                                    .child(m.reactions.clone()),
                            );
                        } else {
                            bottom_row = bottom_row.child(div());
                        }
                        bottom_row = bottom_row.child(
                            div()
                                .text_size(px(10.5))
                                .text_color(tg.bubble_meta)
                                .child(meta_str),
                        );
                        bubble = bubble.child(bottom_row);

                        div()
                            .w_full()
                            .px(px(16.0))
                            .py(px(2.5))
                            .flex()
                            .justify_start()
                            .when(m.outgoing, |el| el.justify_end())
                            .child(bubble)
                            .into_any_element()
                    }
                }
            })
            .size_full();

            let msg_list = div()
                .relative()
                .flex_1()
                .min_h_0()
                .w_full()
                .overflow_hidden()
                .child(msg_vlist)
                .when(!tg_msgs_empty && self.msg_scrolled_up, |el| {
                    el.child(
                        div()
                            .id("tg-to-bottom-fab")
                            .absolute()
                            .right(px(16.0))
                            .bottom(px(14.0))
                            .h(px(34.0))
                            .px(px(12.0))
                            .rounded_full()
                            .bg(pal_tg.surface)
                            .border_1()
                            .border_color(pal_tg.border_strong)
                            .shadow_lg()
                            .flex()
                            .items_center()
                            .gap(px(6.0))
                            .cursor_pointer()
                            .hover(move |s| s.bg(pal_tg.surface2))
                            .on_click(cx.listener(|this, _, _, cx| {
                                cx.stop_propagation();
                                this.msg_scrolled_up = false;
                                this.msg_list_state.set_follow_mode(FollowMode::Tail);
                                this.msg_list_state.scroll_to_end();
                                cx.notify();
                            }))
                            .child(
                                div()
                                    .text_size(px(11.5))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(pal_tg.text)
                                    .child("Xuống cuối"),
                            )
                            .child(icon(IconKind::ChevronDown, 14.0, pal_tg.text)),
                    )
                });

            // Thanh tìm kiếm nội dung cuộc trò chuyện (Ctrl+F)
            let search_bar: Option<AnyElement> = if snap.chat_search_open {
                let st_run = self.store.clone();
                let st_prev = self.store.clone();
                let st_next = self.store.clone();
                let st_close = self.store.clone();
                let inp_ref = self.chat_search_input.clone();
                let hits_len = snap.chat_search_hits.len();
                let count_label = if hits_len == 0 {
                    if snap.chat_search_q.trim().is_empty() {
                        "Nhập từ khoá rồi nhấn Enter".to_string()
                    } else {
                        "0 kết quả".to_string()
                    }
                } else {
                    format!("{}/{}", snap.chat_search_idx + 1, hits_len)
                };
                Some(
                    div()
                        .w_full()
                        .px(px(14.0))
                        .py(px(7.0))
                        .bg(tg.header_bg)
                        .border_b_1()
                        .border_color(tg.border)
                        .flex()
                        .items_center()
                        .gap(px(8.0))
                        .child(icon(IconKind::Search, 14.0, tg.muted))
                        .child(div().flex_1().min_w_0().child(Input::new(&self.chat_search_input)))
                        .child(
                            div()
                                .id("tg-chat-search-go")
                                .px(px(11.0))
                                .py(px(4.5))
                                .rounded_full()
                                .bg(tg.accent)
                                .text_size(px(11.5))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(tg.accent_ink)
                                .cursor_pointer()
                                .on_click(move |_, _, cx| {
                                    let q = inp_ref.read(cx).value().to_string();
                                    telegram_actions::search_in_active_chat(st_run.clone(), q, cx);
                                })
                                .child("Tìm"),
                        )
                        .child(
                            div()
                                .text_size(px(11.5))
                                .text_color(tg.muted)
                                .child(count_label),
                        )
                        .when(hits_len > 0, |el| {
                            el.child(
                                div()
                                    .id("tg-search-prev")
                                    .size(px(26.0))
                                    .rounded_full()
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .hover(|s| s.bg(tg.list_hover))
                                    .cursor_pointer()
                                    .text_size(px(11.0))
                                    .text_color(tg.text)
                                    .on_click(move |_, _, cx| {
                                        st_prev.update(cx, |s, cx| {
                                            let n = s.tg_chat_search_hits.len();
                                            if n > 0 {
                                                s.tg_chat_search_idx =
                                                    if s.tg_chat_search_idx == 0 {
                                                        n - 1
                                                    } else {
                                                        s.tg_chat_search_idx - 1
                                                    };
                                                cx.notify();
                                            }
                                        });
                                    })
                                    .child("▲"),
                            )
                            .child(
                                div()
                                    .id("tg-search-next")
                                    .size(px(26.0))
                                    .rounded_full()
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .hover(|s| s.bg(tg.list_hover))
                                    .cursor_pointer()
                                    .text_size(px(11.0))
                                    .text_color(tg.text)
                                    .on_click(move |_, _, cx| {
                                        st_next.update(cx, |s, cx| {
                                            let n = s.tg_chat_search_hits.len();
                                            if n > 0 {
                                                s.tg_chat_search_idx =
                                                    (s.tg_chat_search_idx + 1) % n;
                                                cx.notify();
                                            }
                                        });
                                    })
                                    .child("▼"),
                            )
                        })
                        .child(
                            div()
                                .id("tg-search-close")
                                .size(px(26.0))
                                .rounded_full()
                                .flex()
                                .items_center()
                                .justify_center()
                                .hover(|s| s.bg(tg.list_hover))
                                .cursor_pointer()
                                .text_size(px(14.0))
                                .text_color(tg.muted)
                                .on_click(move |_, _, cx| {
                                    st_close.update(cx, |s, cx| {
                                        s.tg_chat_search_open = false;
                                        s.tg_chat_search_q.clear();
                                        s.tg_chat_search_hits.clear();
                                        s.tg_chat_search_idx = 0;
                                        cx.notify();
                                    });
                                })
                                .child("×"),
                        )
                        .into_any_element(),
                )
            } else {
                None
            };

            // Thanh Tin nhắn đã ghim đầu phòng chat
            let pinned_bar: Option<AnyElement> = pinned_msg.map(|pm| {
                let st_unpin = self.store.clone();
                let p_pid = pm.peer_id;
                let p_mid = pm.msg_id;
                div()
                    .w_full()
                    .px(px(14.0))
                    .py(px(6.0))
                    .bg(tg.header_bg)
                    .border_b_1()
                    .border_color(tg.border)
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(8.0))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .pl(px(8.0))
                            .border_l_2()
                            .border_color(tg.accent)
                            .flex()
                            .flex_col()
                            .child(
                                div()
                                    .text_size(px(11.0))
                                    .font_weight(FontWeight::BOLD)
                                    .text_color(tg.accent_fg)
                                    .child("Tin nhắn đã ghim"),
                            )
                            .child(
                                div()
                                    .text_size(px(12.0))
                                    .text_color(tg.text)
                                    .truncate()
                                    .child(pm.text),
                            ),
                    )
                    .child(
                        div()
                            .id("tg-unpin-bar")
                            .px(px(6.0))
                            .py(px(2.0))
                            .rounded(px(6.0))
                            .hover(|s| s.bg(tg.list_hover))
                            .cursor_pointer()
                            .text_size(px(11.0))
                            .text_color(tg.muted)
                            .on_click(move |_, _, cx| {
                                telegram_actions::pin_or_unpin_message(
                                    st_unpin.clone(),
                                    p_pid,
                                    p_mid,
                                    false,
                                    cx,
                                );
                            })
                            .child("Bỏ ghim"),
                    )
                    .into_any_element()
            });

            // Lấy Reply Keyboard (nút lệnh nhanh của Bot) từ tin nhắn gần nhất nếu có
            let latest_reply_kb: Vec<Vec<TelegramButtonItem>> = snap
                .messages
                .iter()
                .rev()
                .take(8)
                .find_map(|m| {
                    let (_, rkb) = parse_msg_buttons(m);
                    if rkb.is_empty() { None } else { Some(rkb) }
                })
                .unwrap_or_default();

            // Footer: Vào phòng (khi chưa tham gia) · Kênh chỉ đọc (Tắt tiếng + Rời kênh) · Khung nhập liệu + gợi ý @ /
            let footer_el: AnyElement = if dlg.is_left {
                let st_join_ft = self.store.clone();
                div()
                    .w_full()
                    .h(px(54.0))
                    .px(px(16.0))
                    .bg(tg.input_bg)
                    .border_t_1()
                    .border_color(tg.border)
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(
                        div()
                            .id("tg-footer-join-room")
                            .px(px(28.0))
                            .py(px(9.0))
                            .rounded(px(10.0))
                            .bg(tg.accent)
                            .hover(|s| s.opacity(0.92))
                            .cursor_pointer()
                            .text_size(px(13.5))
                            .font_weight(FontWeight::BOLD)
                            .text_color(tg.accent_ink)
                            .on_click(move |_, _, cx| {
                                telegram_actions::join_active_room(
                                    st_join_ft.clone(),
                                    active_pid,
                                    cx,
                                );
                            })
                            .child(if dlg.is_channel {
                                "Vào phòng (Tham gia kênh)"
                            } else {
                                "Vào phòng (Tham gia nhóm)"
                            }),
                    )
                    .into_any_element()
            } else if dlg.is_channel {
                let st_mute_ch = self.store.clone();
                let st_leave_ch = self.store.clone();
                let next_mute_ch = !dlg.is_muted;
                let ch_title = dlg.title.clone();
                div()
                    .w_full()
                    .h(px(50.0))
                    .px(px(16.0))
                    .bg(tg.input_bg)
                    .border_t_1()
                    .border_color(tg.border)
                    .flex()
                    .items_center()
                    .justify_center()
                    .gap(px(12.0))
                    .child(
                        div()
                            .id("tg-chan-mute-btn")
                            .px(px(16.0))
                            .py(px(7.0))
                            .rounded(px(9.0))
                            .bg(hexa(tg.accent_rgb, 0.14))
                            .hover(|s| s.bg(hexa(tg.accent_rgb, 0.24)))
                            .cursor_pointer()
                            .text_size(px(12.5))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(tg.accent_fg)
                            .on_click(move |_, _, cx| {
                                telegram_actions::toggle_dialog_muted(
                                    st_mute_ch.clone(),
                                    active_pid,
                                    next_mute_ch,
                                    cx,
                                );
                            })
                            .child(if dlg.is_muted {
                                "Bật thông báo kênh"
                            } else {
                                "Tắt thông báo kênh"
                            }),
                    )
                    .child(
                        div()
                            .id("tg-chan-leave-btn")
                            .px(px(16.0))
                            .py(px(7.0))
                            .rounded(px(9.0))
                            .bg(hexa(0xEF4444, 0.14))
                            .hover(|s| s.bg(hexa(0xEF4444, 0.24)))
                            .cursor_pointer()
                            .text_size(px(12.5))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(hex(0xEF4444))
                            .on_click(move |_, _, cx| {
                                st_leave_ch.update(cx, |s, cx| {
                                    s.tg_leave_confirm =
                                        Some((active_pid, ch_title.clone(), true));
                                    cx.notify();
                                });
                            })
                            .child("Rời phòng (Rời kênh)"),
                    )
                    .into_any_element()
            } else {
                let st_cancel_rep = self.store.clone();
                let st_cancel_ed = self.store.clone();
                let st_tog_attach = self.store.clone();
                let st_tog_cap = self.store.clone();
                let st_tog_cmd = self.store.clone();
                let st_tog_emoji = self.store.clone();
                let st_send_photo = self.store.clone();
                let st_send_doc = self.store.clone();
                let st_paste = self.store.clone();

                // Danh sách gợi ý `@` (Mention thành viên nhóm & danh bạ)
                let mention_candidates: Vec<(String, String)> =
                    if let Some((_, mq)) = trailing_tg_mention(&self.draft_text) {
                        let q = mq.to_lowercase();
                        let mut list: Vec<(String, String)> = Vec::new();
                        if dlg.is_group && (q.is_empty() || "all".starts_with(&q) || "tatca".starts_with(&q)) {
                            list.push(("@all".into(), "Nhắc tất cả thành viên nhóm".into()));
                        }
                        for mem in &snap.active_members {
                            let tok = if !mem.username.is_empty() {
                                format!("@{}", mem.username)
                            } else {
                                format!("@{}", mem.name.replace(' ', "_"))
                            };
                            if q.is_empty()
                                || mem.name.to_lowercase().contains(&q)
                                || mem.username.to_lowercase().contains(&q)
                            {
                                if !list.iter().any(|x| x.0.eq_ignore_ascii_case(&tok)) {
                                    list.push((tok, mem.name.clone()));
                                }
                            }
                            if list.len() >= 10 {
                                break;
                            }
                        }
                        if list.len() < 8 {
                            for ct in &snap.contacts {
                                if ct.username.is_empty() {
                                    continue;
                                }
                                let tok = format!("@{}", ct.username);
                                let nm = ct.display_name();
                                if q.is_empty()
                                    || nm.to_lowercase().contains(&q)
                                    || ct.username.to_lowercase().contains(&q)
                                {
                                    if !list.iter().any(|x| x.0.eq_ignore_ascii_case(&tok)) {
                                        list.push((tok, nm));
                                    }
                                }
                                if list.len() >= 10 {
                                    break;
                                }
                            }
                        }
                        list
                    } else {
                        Vec::new()
                    };

                // Danh sách gợi ý lệnh `/` (từ Bot thật của Telegram hoặc lệnh phổ biến)
                let cmd_typing_q = trailing_tg_command(&self.draft_text);
                let show_cmd_pop = snap.cmd_menu_open || cmd_typing_q.is_some();
                let cmd_candidates: Vec<TelegramBotCommand> = if show_cmd_pop {
                    let q = cmd_typing_q.unwrap_or("").to_lowercase();
                    let source: Vec<TelegramBotCommand> = if !snap.bot_commands.is_empty() {
                        snap.bot_commands.clone()
                    } else {
                        DEFAULT_BOT_COMMANDS
                            .iter()
                            .map(|(c, d)| TelegramBotCommand {
                                command: (*c).to_string(),
                                description: (*d).to_string(),
                            })
                            .collect()
                    };
                    source
                        .into_iter()
                        .filter(|c| {
                            q.is_empty()
                                || c.command.to_lowercase().contains(&q)
                                || c.description.to_lowercase().contains(&q)
                        })
                        .take(12)
                        .collect()
                } else {
                    Vec::new()
                };

                let mention_pop = if !mention_candidates.is_empty() {
                    let sel_i = self.suggest_idx.min(mention_candidates.len() - 1);
                    let mut mbox = div()
                        .id("tg-mention-popover")
                        .absolute()
                        .bottom(px(58.0))
                        .left(px(12.0))
                        .w(px(320.0))
                        .max_h(px(260.0))
                        .overflow_y_scroll()
                        .p(px(6.0))
                        .rounded(px(12.0))
                        .bg(tg.list_bg)
                        .border_1()
                        .border_color(snap.pal.border_strong)
                        .flex()
                        .flex_col()
                        .gap(px(2.0));
                    for (mi_i, (tok, name)) in mention_candidates.iter().enumerate() {
                        let tok_c = tok.clone();
                        let active_row = mi_i == sel_i;
                        mbox = mbox.child(
                            div()
                                .id(("tg-men-sug", mi_i))
                                .px(px(10.0))
                                .py(px(7.0))
                                .rounded(px(8.0))
                                .bg(if active_row {
                                    hexa(tg.accent_rgb, 0.18)
                                } else {
                                    gpui::transparent_black()
                                })
                                .hover(|s| s.bg(tg.list_hover))
                                .cursor_pointer()
                                .flex()
                                .items_center()
                                .justify_between()
                                .gap(px(8.0))
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    this.apply_mention_token(&tok_c, window, cx);
                                }))
                                .child(
                                    div()
                                        .text_size(px(12.5))
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(tg.accent_fg)
                                        .child(tok.clone()),
                                )
                                .child(
                                    div()
                                        .text_size(px(11.5))
                                        .text_color(tg.muted)
                                        .truncate()
                                        .child(name.clone()),
                                ),
                        );
                    }
                    Some(mbox)
                } else {
                    None
                };

                // Tin nhắn nhanh (`/phím_tắt`) dùng chung DPChat gộp vào popup `/` của Telegram
                let qr_slash_hits: Vec<crate::app::quick_replies::QuickReplyItem> =
                    if show_cmd_pop {
                        let q = cmd_typing_q.unwrap_or("");
                        crate::app::quick_replies::filter_quick_replies(&snap.quick_replies, q)
                            .into_iter()
                            .cloned()
                            .collect()
                    } else {
                        Vec::new()
                    };

                let cmd_pop = if (!cmd_candidates.is_empty() || !qr_slash_hits.is_empty())
                    && mention_candidates.is_empty()
                {
                    let sel_i = if cmd_candidates.is_empty() {
                        0
                    } else {
                        self.suggest_idx.min(cmd_candidates.len() - 1)
                    };
                    let mut cbox = div()
                        .id("tg-cmd-popover")
                        .absolute()
                        .bottom(px(58.0))
                        .left(px(12.0))
                        .w(px(370.0))
                        .max_h(px(320.0))
                        .overflow_y_scroll()
                        .p(px(6.0))
                        .rounded(px(12.0))
                        .bg(tg.list_bg)
                        .border_1()
                        .border_color(snap.pal.border_strong)
                        .flex()
                        .flex_col()
                        .gap(px(2.0));
                    if !qr_slash_hits.is_empty() {
                        cbox = cbox.child(
                            div()
                                .px(px(8.0))
                                .py(px(3.0))
                                .text_size(px(10.5))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(tg.muted)
                                .child("Tin nhắn nhanh (DPChat) — nhấn để chèn"),
                        );
                        for (qi, qr) in qr_slash_hits.iter().enumerate() {
                            let body = qr.content.clone();
                            let st_close_cmd = self.store.clone();
                            cbox = cbox.child(
                                div()
                                    .id(("tg-qr-sug", qi))
                                    .px(px(10.0))
                                    .py(px(6.5))
                                    .rounded(px(8.0))
                                    .hover(|s| s.bg(tg.list_hover))
                                    .cursor_pointer()
                                    .flex()
                                    .items_center()
                                    .gap(px(8.0))
                                    .on_click(cx.listener(move |this, _, window, cx| {
                                        let expanded =
                                            crate::app::quick_replies::expand_variables(&body);
                                        this.draft_text = expanded.clone();
                                        this.draft_input.update(cx, |i, cx| {
                                            i.set_value(expanded, window, cx);
                                            i.focus(window, cx);
                                        });
                                        st_close_cmd.update(cx, |s, cx| {
                                            s.tg_cmd_menu_open = false;
                                            cx.notify();
                                        });
                                    }))
                                    .child(
                                        div()
                                            .px(px(6.0))
                                            .py(px(1.5))
                                            .rounded(px(5.0))
                                            .bg(hexa(0x16A34A, 0.18))
                                            .text_size(px(11.0))
                                            .font_weight(FontWeight::BOLD)
                                            .text_color(hex(0x22C55E))
                                            .child(format!("/{}", qr.shortcut)),
                                    )
                                    .child(
                                        div()
                                            .flex_1()
                                            .min_w_0()
                                            .flex()
                                            .flex_col()
                                            .child(
                                                div()
                                                    .text_size(px(12.0))
                                                    .font_weight(FontWeight::SEMIBOLD)
                                                    .text_color(tg.text)
                                                    .truncate()
                                                    .child(qr.title.clone()),
                                            )
                                            .child(
                                                div()
                                                    .text_size(px(11.0))
                                                    .text_color(tg.muted)
                                                    .truncate()
                                                    .child(qr.content.clone()),
                                            ),
                                    ),
                            );
                        }
                        if !cmd_candidates.is_empty() {
                            cbox = cbox.child(
                                div()
                                    .mt(px(4.0))
                                    .pt(px(4.0))
                                    .border_t_1()
                                    .border_color(tg.border)
                                    .px(px(8.0))
                                    .text_size(px(10.5))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(tg.muted)
                                    .child("Lệnh Bot Telegram"),
                            );
                        }
                    }
                    for (ci_i, cmd) in cmd_candidates.iter().enumerate() {
                        let cmd_send = cmd.command.clone();
                        let cmd_fill = cmd.command.clone();
                        let active_row = ci_i == sel_i;
                        cbox = cbox.child(
                            div()
                                .id(("tg-cmd-sug", ci_i))
                                .px(px(10.0))
                                .py(px(7.0))
                                .rounded(px(8.0))
                                .bg(if active_row {
                                    hexa(tg.accent_rgb, 0.18)
                                } else {
                                    gpui::transparent_black()
                                })
                                .hover(|s| s.bg(tg.list_hover))
                                .cursor_pointer()
                                .flex()
                                .items_center()
                                .justify_between()
                                .gap(px(8.0))
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    this.apply_command_token(&cmd_send, true, window, cx);
                                }))
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w_0()
                                        .flex()
                                        .flex_col()
                                        .child(
                                            div()
                                                .text_size(px(12.5))
                                                .font_weight(FontWeight::BOLD)
                                                .text_color(tg.accent_fg)
                                                .child(format!("/{}", cmd.command)),
                                        )
                                        .when(!cmd.description.is_empty(), |el| {
                                            el.child(
                                                div()
                                                    .text_size(px(11.0))
                                                    .text_color(tg.muted)
                                                    .truncate()
                                                    .child(cmd.description.clone()),
                                            )
                                        }),
                                )
                                .child(
                                    div()
                                        .id(("tg-cmd-fill", ci_i))
                                        .px(px(7.0))
                                        .py(px(3.0))
                                        .rounded(px(6.0))
                                        .bg(tg.list_hover)
                                        .text_size(px(10.5))
                                        .text_color(tg.text)
                                        .cursor_pointer()
                                        .on_mouse_down(MouseButton::Left, |_, _, cx| {
                                            cx.stop_propagation();
                                        })
                                        .on_click(cx.listener(move |this, _, window, cx| {
                                            cx.stop_propagation();
                                            this.apply_command_token(&cmd_fill, false, window, cx);
                                        }))
                                        .child("Điền"),
                                ),
                        );
                    }
                    Some(cbox)
                } else {
                    None
                };

                // Thanh Reply Keyboard của Bot (nếu Bot gửi kèm bàn phím lệnh nhanh)
                let reply_kb_el = if !latest_reply_kb.is_empty() && !self.reply_kb_hidden {
                    let mut rbox = div()
                        .w_full()
                        .px(px(10.0))
                        .py(px(6.0))
                        .border_b_1()
                        .border_color(tg.border)
                        .flex()
                        .flex_col()
                        .gap(px(4.0))
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .justify_between()
                                .child(
                                    div()
                                        .text_size(px(10.5))
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(tg.muted)
                                        .child("Bàn phím lệnh nhanh của Bot"),
                                )
                                .child(
                                    div()
                                        .id("tg-hide-rkb")
                                        .px(px(6.0))
                                        .text_size(px(11.0))
                                        .text_color(tg.muted)
                                        .cursor_pointer()
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.reply_kb_hidden = true;
                                            cx.notify();
                                        }))
                                        .child("Ẩn"),
                                ),
                        );
                    for (ri, rrow) in latest_reply_kb.iter().enumerate() {
                        let mut rdiv = div().w_full().flex().items_center().gap(px(4.0));
                        for (bi, btn) in rrow.iter().enumerate() {
                            let st_rbtn = self.store.clone();
                            let val_go = btn.value.clone();
                            rdiv = rdiv.child(
                                div()
                                    .id(gpui::SharedString::from(format!("tg-rkb-{ri}-{bi}")))
                                    .flex_1()
                                    .min_w_0()
                                    .px(px(8.0))
                                    .py(px(6.0))
                                    .rounded(px(8.0))
                                    .bg(tg.list_hover)
                                    .hover(|s| s.bg(hexa(tg.accent_rgb, 0.2)))
                                    .cursor_pointer()
                                    .text_size(px(12.0))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(tg.text)
                                    .flex()
                                    .justify_center()
                                    .on_click(move |_, _, cx| {
                                        telegram_actions::send_text_message(
                                            st_rbtn.clone(),
                                            val_go.clone(),
                                            cx,
                                        );
                                    })
                                    .child(btn.text.clone()),
                            );
                        }
                        rbox = rbox.child(rdiv);
                    }
                    Some(rbox)
                } else {
                    None
                };

                let mention_cands_key = mention_candidates.clone();
                let cmd_cands_key = cmd_candidates.clone();

                // Popover Đính kèm (Ảnh / Tệp & Video)
                let attach_pop = if snap.attach_open {
                    Some(
                        div()
                            .id("tg-attach-popover")
                            .absolute()
                            .bottom(px(58.0))
                            .left(px(12.0))
                            .w(px(208.0))
                            .p(px(6.0))
                            .rounded(px(10.0))
                            .bg(tg.list_bg)
                            .border_1()
                            .border_color(snap.pal.border_strong)
                            .flex()
                            .flex_col()
                            .gap(px(2.0))
                            .child(
                                div()
                                    .id("tg-att-photo")
                                    .px(px(10.0))
                                    .py(px(8.0))
                                    .rounded(px(8.0))
                                    .hover(|s| s.bg(tg.list_hover))
                                    .cursor_pointer()
                                    .flex()
                                    .items_center()
                                    .gap(px(8.0))
                                    .text_size(px(12.5))
                                    .text_color(tg.text)
                                    .on_click(cx.listener(move |this, _, window, cx| {
                                        let cap = this.take_draft_caption(window, cx);
                                        st_send_photo.update(cx, |s, cx| {
                                            s.tg_attach_menu_open = false;
                                            cx.notify();
                                        });
                                        telegram_actions::pick_and_send_media(
                                            st_send_photo.clone(),
                                            true,
                                            cap,
                                            cx,
                                        );
                                    }))
                                    .child(icon(IconKind::Image, 15.0, tg.accent_fg))
                                    .child("Gửi hình ảnh"),
                            )
                            .child(
                                div()
                                    .id("tg-att-file")
                                    .px(px(10.0))
                                    .py(px(8.0))
                                    .rounded(px(8.0))
                                    .hover(|s| s.bg(tg.list_hover))
                                    .cursor_pointer()
                                    .flex()
                                    .items_center()
                                    .gap(px(8.0))
                                    .text_size(px(12.5))
                                    .text_color(tg.text)
                                    .on_click(cx.listener(move |this, _, window, cx| {
                                        let cap = this.take_draft_caption(window, cx);
                                        st_send_doc.update(cx, |s, cx| {
                                            s.tg_attach_menu_open = false;
                                            cx.notify();
                                        });
                                        telegram_actions::pick_and_send_media(
                                            st_send_doc.clone(),
                                            false,
                                            cap,
                                            cx,
                                        );
                                    }))
                                    .child(icon(IconKind::File, 15.0, tg.accent_fg))
                                    .child("Gửi tệp / Video"),
                            ),
                    )
                } else {
                    None
                };

                // Popover Chụp & cắt (crop) màn hình đa chế độ chuẩn Zalo DPChat
                let capture_pop = if snap.capture_open {
                    use crate::system::screenshot::CaptureMode;
                    let hide_win = self.screenshot_hide_window;
                    let pal_cap = snap.pal;
                    let mode_pill = |id: &'static str,
                                     label: &'static str,
                                     selected: bool,
                                     target_hide: bool,
                                     cx: &mut Context<Self>|
                     -> AnyElement {
                        div()
                            .id(id)
                            .flex_1()
                            .py(px(4.5))
                            .px(px(6.0))
                            .rounded_full()
                            .bg(if selected {
                                hexa(tg.accent_rgb, 0.18)
                            } else {
                                gpui::transparent_black()
                            })
                            .text_size(px(11.5))
                            .font_weight(if selected {
                                FontWeight::SEMIBOLD
                            } else {
                                FontWeight::MEDIUM
                            })
                            .text_color(if selected { tg.accent_fg } else { tg.muted })
                            .flex()
                            .items_center()
                            .justify_center()
                            .cursor_pointer()
                            .hover(move |s| s.bg(if selected { hexa(tg.accent_rgb, 0.22) } else { tg.list_hover }))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                cx.stop_propagation();
                                this.screenshot_hide_window = target_hide;
                                cx.notify();
                            }))
                            .child(label)
                            .into_any_element()
                    };
                    let make_cap_action = |id: SharedString,
                                           kind: IconKind,
                                           title: String,
                                           subtitle: Option<String>,
                                           mode: CaptureMode,
                                           cx: &mut Context<Self>|
                     -> AnyElement {
                        let mut col = div().flex().flex_col().min_w_0().child(
                            div()
                                .text_size(px(12.5))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(tg.text)
                                .truncate()
                                .child(title),
                        );
                        if let Some(sub) = subtitle {
                            col = col.child(
                                div()
                                    .text_size(px(10.5))
                                    .text_color(tg.muted)
                                    .truncate()
                                    .child(sub),
                            );
                        }
                        div()
                            .id(id)
                            .px(px(9.0))
                            .py(px(7.0))
                            .rounded(px(9.0))
                            .hover(|s| s.bg(tg.list_hover))
                            .cursor_pointer()
                            .flex()
                            .items_center()
                            .gap(px(9.0))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                cx.stop_propagation();
                                let hide = this.screenshot_hide_window;
                                telegram_actions::capture_screenshot(
                                    this.store.clone(),
                                    mode.clone(),
                                    hide,
                                    cx,
                                );
                            }))
                            .child(
                                div()
                                    .size(px(26.0))
                                    .flex_shrink_0()
                                    .rounded_full()
                                    .bg(hexa(tg.accent_rgb, 0.14))
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .child(icon(kind, 14.5, tg.accent_fg)),
                            )
                            .child(col)
                            .into_any_element()
                    };

                    let mut pop = div()
                        .id("tg-capture-popover")
                        .absolute()
                        .bottom(px(58.0))
                        .left(px(48.0))
                        .w(px(264.0))
                        .p(px(6.0))
                        .rounded(px(12.0))
                        .bg(tg.list_bg)
                        .border_1()
                        .border_color(pal_cap.border_strong)
                        .shadow_lg()
                        .occlude()
                        .flex()
                        .flex_col()
                        .gap(px(3.0))
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap(px(4.0))
                                .p(px(3.0))
                                .rounded_full()
                                .bg(tg.list_hover)
                                .child(mode_pill("tg-cap-mode-hide", "Ẩn DPChat", hide_win, true, cx))
                                .child(mode_pill("tg-cap-mode-show", "Kèm DPChat", !hide_win, false, cx)),
                        )
                        .child(div().h(px(1.0)).mx(px(4.0)).my(px(2.0)).bg(tg.border))
                        .child(make_cap_action(
                            SharedString::from("tg-cap-region"),
                            IconKind::Screenshot,
                            "Chụp & cắt vùng chọn (crop)".into(),
                            Some("Kéo chuột khoanh vùng bất kỳ".into()),
                            CaptureMode::Region,
                            cx,
                        ));

                    if self.screenshot_monitors.len() <= 1 {
                        let (mode, sub) = if let Some(m) = self.screenshot_monitors.first() {
                            (
                                CaptureMode::Monitor {
                                    x: m.x,
                                    y: m.y,
                                    width: m.width,
                                    height: m.height,
                                },
                                Some(format!("{} × {} px", m.width, m.height)),
                            )
                        } else {
                            (CaptureMode::AllMonitors, None)
                        };
                        pop = pop.child(make_cap_action(
                            SharedString::from("tg-cap-full-single"),
                            IconKind::Monitor,
                            "Chụp toàn màn hình".into(),
                            sub,
                            mode,
                            cx,
                        ));
                    } else {
                        for m in self.screenshot_monitors.clone() {
                            let title = if m.is_primary {
                                format!("Màn hình {} (Chính)", m.index)
                            } else {
                                format!("Màn hình {}", m.index)
                            };
                            let sub = Some(format!("{} × {} px", m.width, m.height));
                            pop = pop.child(make_cap_action(
                                SharedString::from(format!("tg-cap-mon-{}", m.index)),
                                IconKind::Monitor,
                                title,
                                sub,
                                CaptureMode::Monitor {
                                    x: m.x,
                                    y: m.y,
                                    width: m.width,
                                    height: m.height,
                                },
                                cx,
                            ));
                        }
                        pop = pop.child(make_cap_action(
                            SharedString::from("tg-cap-all-mons"),
                            IconKind::Maximize,
                            "Chụp tất cả màn hình".into(),
                            Some(format!("Gộp {} màn hình", self.screenshot_monitors.len())),
                            CaptureMode::AllMonitors,
                            cx,
                        ));
                    }
                    Some(pop)
                } else {
                    None
                };

                // Popover bảng chọn Icon / Emoji phân nhóm
                let emoji_pop = if snap.emoji_open {
                    let cat_idx = self.emoji_cat.min(TG_EMOJI_GROUPS.len() - 1);
                    let mut cat_tabs = div()
                        .w_full()
                        .pb(px(6.0))
                        .border_b_1()
                        .border_color(tg.border)
                        .flex()
                        .items_center()
                        .gap(px(4.0));
                    for (ci, (cname, _)) in TG_EMOJI_GROUPS.iter().enumerate() {
                        let active = ci == cat_idx;
                        cat_tabs = cat_tabs.child(
                            div()
                                .id(("tg-em-cat", ci))
                                .px(px(8.0))
                                .py(px(4.0))
                                .rounded(px(6.0))
                                .bg(if active {
                                    hexa(tg.accent_rgb, 0.18)
                                } else {
                                    gpui::transparent_black()
                                })
                                .text_size(px(11.5))
                                .font_weight(if active {
                                    FontWeight::SEMIBOLD
                                } else {
                                    FontWeight::NORMAL
                                })
                                .text_color(if active { tg.accent_fg } else { tg.muted })
                                .cursor_pointer()
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.emoji_cat = ci;
                                    cx.notify();
                                }))
                                .child(*cname),
                        );
                    }
                    let mut grid = div()
                        .w_full()
                        .pt(px(6.0))
                        .flex()
                        .flex_wrap()
                        .gap(px(3.0));
                    for (ei, em) in TG_EMOJI_GROUPS[cat_idx].1.iter().enumerate() {
                        let em_s = *em;
                        grid = grid.child(
                            div()
                                .id(("tg-em-btn", ei))
                                .size(px(32.0))
                                .rounded(px(7.0))
                                .hover(|s| s.bg(tg.list_hover))
                                .cursor_pointer()
                                .flex()
                                .items_center()
                                .justify_center()
                                .text_size(px(18.0))
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    this.insert_emoji(em_s, window, cx);
                                }))
                                .child(em_s),
                        );
                    }
                    Some(
                        div()
                            .id("tg-emoji-popover")
                            .absolute()
                            .bottom(px(58.0))
                            .right(px(12.0))
                            .w(px(306.0))
                            .p(px(10.0))
                            .rounded(px(12.0))
                            .bg(tg.list_bg)
                            .border_1()
                            .border_color(snap.pal.border_strong)
                            .flex()
                            .flex_col()
                            .child(cat_tabs)
                            .child(grid),
                    )
                } else {
                    None
                };

                let is_draft_focused = self.draft_input.read(cx).focus_handle(cx).is_focused(window);
                let tg_pending_strip = if !snap.pending_attachments.is_empty() {
                    let st_rm = self.store.clone();
                    let st_clr = self.store.clone();
                    Some(crate::ui::common::render_pending_attachments_strip(
                        "tg",
                        &self.store,
                        &snap.pending_attachments,
                        snap.pal,
                        move |path, cx| {
                            telegram_actions::tg_remove_pending_attachment(
                                st_rm.clone(),
                                &path,
                                cx,
                            );
                        },
                        move |cx| {
                            telegram_actions::tg_clear_pending_attachments(st_clr.clone(), cx);
                        },
                        cx,
                    ))
                } else {
                    None
                };
                let shell_radius = if tg_pending_strip.is_some()
                    || snap.reply_to.is_some()
                    || snap.edit_msg.is_some()
                    || reply_kb_el.is_some()
                {
                    16.0
                } else {
                    22.0
                };
                let tg_composer_shell = div()
                    .id("tg-composer-shell")
                    .w_full()
                    .rounded(px(shell_radius))
                    .bg(tg.input_bg)
                    .border_1()
                    .border_color(if is_draft_focused {
                        if snap.pal.is_dark {
                            hexa(tg.accent_rgb, 0.78)
                        } else {
                            tg.accent
                        }
                    } else {
                        snap.pal.border_strong
                    })
                    .shadow(if is_draft_focused {
                        vec![
                            BoxShadow {
                                color: hexa(tg.accent_rgb, if snap.pal.is_dark { 0.28 } else { 0.16 }),
                                offset: point(px(0.0), px(0.0)),
                                blur_radius: px(12.0),
                                spread_radius: px(1.0),
                                inset: false,
                            },
                            BoxShadow {
                                color: hexa(0x000000, if snap.pal.is_dark { 0.30 } else { 0.07 }),
                                offset: point(px(0.0), px(3.0)),
                                blur_radius: px(12.0),
                                spread_radius: px(0.0),
                                inset: false,
                            },
                        ]
                    } else {
                        vec![BoxShadow {
                            color: hexa(0x000000, if snap.pal.is_dark { 0.26 } else { 0.06 }),
                            offset: point(px(0.0), px(2.0)),
                            blur_radius: px(10.0),
                            spread_radius: px(0.0),
                            inset: false,
                        }]
                    })
                    .overflow_hidden()
                    .flex()
                    .flex_col()
                    .children(tg_pending_strip)
                    .children(reply_kb_el)
                    .when_some(snap.edit_msg.clone(), |el, ed| {
                        el.child(
                            div()
                                .w_full()
                                .px(px(14.0))
                                .py(px(6.0))
                                .border_b_1()
                                .border_color(tg.border)
                                .flex()
                                .items_center()
                                .justify_between()
                                .gap(px(8.0))
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w_0()
                                        .pl(px(8.0))
                                        .border_l_2()
                                        .border_color(hex(0xF59E0B))
                                        .text_size(px(12.0))
                                        .text_color(hex(0xF59E0B))
                                        .truncate()
                                        .child(format!("Đang chỉnh sửa: {}", ed.text)),
                                )
                                .child(
                                    div()
                                        .id("tg-cancel-edit")
                                        .size(px(24.0))
                                        .rounded_full()
                                        .hover(|s| s.bg(tg.list_hover))
                                        .flex()
                                        .items_center()
                                        .justify_center()
                                        .cursor_pointer()
                                        .text_color(tg.muted)
                                        .on_click(cx.listener(move |this, _, window, cx| {
                                            this.loaded_edit_key = None;
                                            this.draft_input
                                                .update(cx, |i, cx| i.set_value("", window, cx));
                                            st_cancel_ed.update(cx, |s, cx| {
                                                s.tg_edit_msg = None;
                                                cx.notify();
                                            });
                                        }))
                                        .child("×"),
                                ),
                        )
                    })
                    .when_some(snap.reply_to.clone(), |el, rep| {
                        el.child(
                            div()
                                .w_full()
                                .px(px(14.0))
                                .py(px(6.0))
                                .border_b_1()
                                .border_color(tg.border)
                                .flex()
                                .items_center()
                                .justify_between()
                                .gap(px(8.0))
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w_0()
                                        .pl(px(8.0))
                                        .border_l_2()
                                        .border_color(tg.accent)
                                        .text_size(px(12.0))
                                        .text_color(tg.muted)
                                        .truncate()
                                        .child(format!("Trả lời: {}", rep.text)),
                                )
                                .child(
                                    div()
                                        .id("tg-cancel-reply")
                                        .size(px(24.0))
                                        .rounded_full()
                                        .hover(|s| s.bg(tg.list_hover))
                                        .flex()
                                        .items_center()
                                        .justify_center()
                                        .cursor_pointer()
                                        .text_color(tg.muted)
                                        .on_click(move |_, _, cx| {
                                            st_cancel_rep.update(cx, |s, cx| {
                                                s.tg_reply_to = None;
                                                cx.notify();
                                            });
                                        })
                                        .child("×"),
                                ),
                        )
                    })
                    .when_some(
                        {
                            let s = self.store.read(cx);
                            if s.voice_rec_target
                                == Some(crate::system::voice_recorder::VoiceTarget::Telegram)
                            {
                                Some(s.voice_rec_sending)
                            } else {
                                None
                            }
                        },
                        |el, tg_rec_sending| {
                            let rsnap = crate::system::voice_recorder::snapshot();
                            let st_rc = self.store.clone();
                            let st_rs = self.store.clone();
                            el.child(
                                div()
                                    .px(px(10.0))
                                    .pt(px(8.0))
                                    .child(crate::ui::common::render_voice_recorder_bar(
                                        "tg",
                                        snap.pal,
                                        tg.accent_rgb,
                                        &rsnap,
                                        tg_rec_sending,
                                        move |cx| crate::app::cancel_voice_recording(st_rc.clone(), cx),
                                        move |cx| {
                                            telegram_actions::finish_and_send_voice(st_rs.clone(), cx)
                                        },
                                    )),
                            )
                        },
                    )
                    .child(
                        div()
                            .w_full()
                            .px(px(6.0))
                            .py(px(5.0))
                            .flex()
                            .items_end()
                            .gap(px(4.0))
                            .child(
                                div()
                                    .id("tg-attach-btn")
                                    .size(px(32.0))
                                    .rounded_full()
                                    .bg(if snap.attach_open {
                                        hexa(tg.accent_rgb, 0.16)
                                    } else {
                                        gpui::transparent_black()
                                    })
                                    .hover(|s| s.bg(tg.list_hover))
                                    .flex_shrink_0()
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .cursor_pointer()
                                    .tooltip(|w, cx| Tooltip::new("Gửi ảnh / tệp / video").build(w, cx))
                                    .on_click(move |_, _, cx| {
                                        st_tog_attach.update(cx, |s, cx| {
                                            let next = !s.tg_attach_menu_open;
                                            s.tg_attach_menu_open = next;
                                            s.tg_capture_menu_open = false;
                                            s.tg_emoji_open = false;
                                            cx.notify();
                                        });
                                    })
                                    .child(icon(
                                        IconKind::Paperclip,
                                        16.5,
                                        if snap.attach_open { tg.accent_fg } else { tg.muted },
                                    )),
                            )
                            .child(
                                div()
                                    .id("tg-capture-btn")
                                    .size(px(32.0))
                                    .rounded_full()
                                    .bg(if snap.capture_open {
                                        hexa(tg.accent_rgb, 0.16)
                                    } else {
                                        gpui::transparent_black()
                                    })
                                    .hover(|s| s.bg(tg.list_hover))
                                    .flex_shrink_0()
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .cursor_pointer()
                                    .tooltip(|w, cx| Tooltip::new("Chụp / cắt màn hình").build(w, cx))
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        let opened = st_tog_cap.update(cx, |s, cx| {
                                            let next = !s.tg_capture_menu_open;
                                            s.tg_capture_menu_open = next;
                                            s.tg_attach_menu_open = false;
                                            s.tg_emoji_open = false;
                                            cx.notify();
                                            next
                                        });
                                        if opened {
                                            this.screenshot_monitors =
                                                crate::system::screenshot::list_monitors();
                                        }
                                    }))
                                    .child(icon(
                                        IconKind::Screenshot,
                                        16.5,
                                        if snap.capture_open { tg.accent_fg } else { tg.muted },
                                    )),
                            )
                            .child(
                                div()
                                    .id("tg-cmd-menu-btn")
                                    .size(px(32.0))
                                    .rounded_full()
                                    .bg(if snap.cmd_menu_open {
                                        hexa(tg.accent_rgb, 0.18)
                                    } else {
                                        gpui::transparent_black()
                                    })
                                    .hover(|s| s.bg(tg.list_hover))
                                    .flex_shrink_0()
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .cursor_pointer()
                                    .text_size(px(14.5))
                                    .font_weight(FontWeight::BOLD)
                                    .text_color(if snap.cmd_menu_open {
                                        tg.accent_fg
                                    } else {
                                        tg.muted
                                    })
                                    .tooltip(|w, cx| {
                                        Tooltip::new("Menu lệnh Bot (/)").build(w, cx)
                                    })
                                    .on_click(move |_, _, cx| {
                                        st_tog_cmd.update(cx, |s, cx| {
                                            let next = !s.tg_cmd_menu_open;
                                            s.tg_cmd_menu_open = next;
                                            s.tg_attach_menu_open = false;
                                            s.tg_capture_menu_open = false;
                                            s.tg_emoji_open = false;
                                            cx.notify();
                                        });
                                    })
                                    .child("/"),
                            )
                            .child({
                                let st_ta_paste = self.store.clone();
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .px(px(4.0))
                                    .py(px(5.0))
                                    .child(
                                        Textarea::new(&self.draft_input)
                                            .font_family(cx.theme().font_family.clone())
                                            .text_size(px(13.5))
                                            .line_height(px(20.0))
                                            .appearance(false)
                                            .bordered(false)
                                            .on_paste(move |clipboard, _window, cx| {
                                                let mut ext_paths: Vec<PathBuf> = Vec::new();
                                                let mut has_image = false;
                                                for entry in clipboard.entries() {
                                                    match entry {
                                                        ClipboardEntry::ExternalPaths(ep) => {
                                                            for p in ep.paths() {
                                                                if p.is_file() {
                                                                    ext_paths.push(p.to_path_buf());
                                                                }
                                                            }
                                                        }
                                                        ClipboardEntry::Image(_) => {
                                                            has_image = true;
                                                        }
                                                        ClipboardEntry::String(_) => {}
                                                    }
                                                }
                                                if !ext_paths.is_empty() {
                                                    telegram_actions::tg_queue_pending_files(
                                                        st_ta_paste.clone(),
                                                        ext_paths,
                                                        cx,
                                                    );
                                                    return true;
                                                }
                                                let plain_opt =
                                                    clipboard.text().filter(|t| !t.is_empty());
                                                if has_image || plain_opt.is_none() {
                                                    telegram_actions::tg_paste_clipboard_media(
                                                        st_ta_paste.clone(),
                                                        cx,
                                                    );
                                                    return true;
                                                }
                                                false
                                            }),
                                    )
                            })
                            .child(
                                div()
                                    .id("tg-emoji-btn")
                                    .size(px(32.0))
                                    .rounded_full()
                                    .bg(if snap.emoji_open {
                                        hexa(tg.accent_rgb, 0.16)
                                    } else {
                                        gpui::transparent_black()
                                    })
                                    .hover(|s| s.bg(tg.list_hover))
                                    .flex_shrink_0()
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .cursor_pointer()
                                    .tooltip(|w, cx| Tooltip::new("Biểu tượng cảm xúc / Icon").build(w, cx))
                                    .on_click(move |_, _, cx| {
                                        st_tog_emoji.update(cx, |s, cx| {
                                            let next = !s.tg_emoji_open;
                                            s.tg_emoji_open = next;
                                            s.tg_attach_menu_open = false;
                                            s.tg_capture_menu_open = false;
                                            cx.notify();
                                        });
                                    })
                                    .child(icon(
                                        IconKind::Smile,
                                        17.0,
                                        if snap.emoji_open { tg.accent_fg } else { tg.muted },
                                    )),
                            )
                            .child({
                                let st_tg_sched = self.store.clone();
                                let inp_tg_sched = self.draft_input.clone();
                                let sched_pid = dlg.peer_id;
                                let sched_title = dlg.title.clone();
                                div()
                                    .id("tg-schedule-btn")
                                    .size(px(32.0))
                                    .rounded_full()
                                    .hover(|s| s.bg(tg.list_hover))
                                    .flex_shrink_0()
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .cursor_pointer()
                                    .tooltip(|w, cx| {
                                        Tooltip::new("Hẹn giờ gửi tin Telegram (Telegram Cloud 24/7)")
                                            .build(w, cx)
                                    })
                                    .on_click(move |_, _, cx| {
                                        let draft = inp_tg_sched.read(cx).value().to_string();
                                        crate::app::scheduler::open_schedule_modal(
                                            st_tg_sched.clone(),
                                            "telegram",
                                            sched_pid.to_string(),
                                            sched_title.clone(),
                                            draft,
                                            cx,
                                        );
                                    })
                                    .child(icon(IconKind::Clock, 16.0, tg.muted))
                            })
                            .child({
                                let tg_rec_on = self.store.read(cx).voice_rec_target
                                    == Some(crate::system::voice_recorder::VoiceTarget::Telegram);
                                let st_tg_mic = self.store.clone();
                                div()
                                    .id("tg-mic-btn")
                                    .size(px(32.0))
                                    .rounded_full()
                                    .bg(if tg_rec_on {
                                        hexa(0xEF4444, 0.2)
                                    } else {
                                        gpui::transparent_black()
                                    })
                                    .hover(|s| s.bg(tg.list_hover))
                                    .flex_shrink_0()
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .cursor_pointer()
                                    .tooltip(move |w, cx| {
                                        Tooltip::new(if tg_rec_on {
                                            "Đang ghi âm — bấm để dừng và gửi"
                                        } else {
                                            "Ghi âm tin nhắn thoại Telegram"
                                        })
                                        .build(w, cx)
                                    })
                                    .on_click(move |_, _, cx| {
                                        if tg_rec_on {
                                            telegram_actions::finish_and_send_voice(
                                                st_tg_mic.clone(),
                                                cx,
                                            );
                                        } else {
                                            crate::app::start_voice_recording_with_ticker(
                                                st_tg_mic.clone(),
                                                crate::system::voice_recorder::VoiceTarget::Telegram,
                                                cx,
                                            );
                                        }
                                    })
                                    .child(icon(
                                        IconKind::Mic,
                                        16.5,
                                        if tg_rec_on { hex(0xEF4444) } else { tg.muted },
                                    ))
                            })
                            .child(
                                div()
                                    .id("tg-send-btn")
                                    .size(px(32.0))
                                    .rounded_full()
                                    .bg(if snap.edit_msg.is_some() {
                                        hex(0xF59E0B)
                                    } else {
                                        tg.accent
                                    })
                                    .flex_shrink_0()
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .cursor_pointer()
                                    .hover(|s| s.opacity(0.92))
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.send_current_draft(window, cx);
                                    }))
                                    .child(icon(
                                        if snap.edit_msg.is_some() {
                                            IconKind::CheckDouble
                                        } else {
                                            IconKind::Send
                                        },
                                        15.5,
                                        if snap.edit_msg.is_some() {
                                            hex(0xFFFFFF)
                                        } else {
                                            tg.accent_ink
                                        },
                                    )),
                            ),
                    );

                div()
                    .relative()
                    .w_full()
                    .px(px(12.0))
                    .pt(px(4.0))
                    .pb(px(9.0))
                    .bg(tg.chat_bg)
                    .flex()
                    .flex_col()
                    .on_key_down(cx.listener(move |this, ev: &KeyDownEvent, window, cx| {
                        let ctrl = ev.keystroke.modifiers.control || ev.keystroke.modifiers.platform;
                        let key = ev.keystroke.key.as_str();
                        if ctrl && key.eq_ignore_ascii_case("v") {
                            if telegram_actions::paste_clipboard_image_and_send(
                                st_paste.clone(),
                                String::new(),
                                cx,
                            ) {
                                cx.stop_propagation();
                                return;
                            }
                        }
                        if !mention_cands_key.is_empty() {
                            if key == "down" {
                                this.suggest_idx = (this.suggest_idx + 1) % mention_cands_key.len();
                                cx.notify();
                                cx.stop_propagation();
                            } else if key == "up" {
                                this.suggest_idx = if this.suggest_idx == 0 {
                                    mention_cands_key.len() - 1
                                } else {
                                    this.suggest_idx - 1
                                };
                                cx.notify();
                                cx.stop_propagation();
                            } else if key == "tab" {
                                let idx = this.suggest_idx.min(mention_cands_key.len() - 1);
                                let tok = mention_cands_key[idx].0.clone();
                                this.apply_mention_token(&tok, window, cx);
                                cx.stop_propagation();
                            }
                        } else if !cmd_cands_key.is_empty() {
                            if key == "down" {
                                this.suggest_idx = (this.suggest_idx + 1) % cmd_cands_key.len();
                                cx.notify();
                                cx.stop_propagation();
                            } else if key == "up" {
                                this.suggest_idx = if this.suggest_idx == 0 {
                                    cmd_cands_key.len() - 1
                                } else {
                                    this.suggest_idx - 1
                                };
                                cx.notify();
                                cx.stop_propagation();
                            } else if key == "tab" {
                                let idx = this.suggest_idx.min(cmd_cands_key.len() - 1);
                                let cmd = cmd_cands_key[idx].command.clone();
                                this.apply_command_token(&cmd, false, window, cx);
                                cx.stop_propagation();
                            }
                        }
                    }))
                    .children(mention_pop)
                    .children(cmd_pop)
                    .children(attach_pop)
                    .children(capture_pop)
                    .children(emoji_pop)
                    .child(tg_composer_shell)
                    .into_any_element()
            };

            let st_hdr_join = self.store.clone();
            let st_hdr_leave = self.store.clone();
            let st_hdr_open_join = self.store.clone();
            let hdr_leave_title = dlg.title.clone();
            let hdr_title_clean = crate::ui::common::single_line_text(&dlg.title);
            let hdr_title_tip = hdr_title_clean.clone();
            let hdr_sub_clean = crate::ui::common::single_line_text(&subtitle);
            let hdr_is_chan = dlg.is_channel;
            let hdr_is_room = dlg.is_group || dlg.is_channel;
            let hdr_is_left = dlg.is_left;
            let hdr_avatar = render_tg_avatar(
                &self.store,
                snap.avatars.get(&dlg.peer_id),
                dlg.peer_id,
                &dlg.title,
                dlg.is_saved_messages,
                dlg.is_group,
                dlg.is_channel,
                tg.header_bg,
                38.0,
                14.0,
                cx,
            );
            let st_drop_tg = self.store.clone();
            let st_stage_paste = self.store.clone();
            let drop_border = tg.accent_fg;
            div()
                .flex_1()
                .min_w_0()
                .h_full()
                .bg(tg.chat_bg)
                .flex()
                .flex_col()
                .drag_over::<ExternalPaths>(move |style, _, _, _| {
                    style
                        .bg(hexa(tg.accent_rgb, 0.08))
                        .border_2()
                        .border_color(drop_border)
                })
                .on_drop::<ExternalPaths>(cx.listener(move |this, paths: &ExternalPaths, window, cx| {
                    let list: Vec<PathBuf> = paths.paths().to_vec();
                    if !list.is_empty() {
                        let cap = this.take_draft_caption(window, cx);
                        telegram_actions::send_dropped_files(st_drop_tg.clone(), list, cap, cx);
                    }
                }))
                .on_key_down(move |ev: &KeyDownEvent, _window, cx| {
                    let ctrl = ev.keystroke.modifiers.control || ev.keystroke.modifiers.platform;
                    if ctrl
                        && ev.keystroke.key.eq_ignore_ascii_case("v")
                        && telegram_actions::paste_clipboard_image_and_send(
                            st_stage_paste.clone(),
                            String::new(),
                            cx,
                        )
                    {
                        cx.stop_propagation();
                    }
                })
                .child(
                    div()
                        .h(px(56.0))
                        .px(px(16.0))
                        .bg(tg.header_bg)
                        .border_b_1()
                        .border_color(tg.border)
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap(px(10.0))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .overflow_hidden()
                                .flex()
                                .items_center()
                                .gap(px(10.0))
                                .child(div().flex_shrink_0().child(hdr_avatar))
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w_0()
                                        .overflow_hidden()
                                        .flex()
                                        .flex_col()
                                        .child(
                                            div()
                                                .id("tg-hdr-title")
                                                .w_full()
                                                .min_w_0()
                                                .overflow_hidden()
                                                .whitespace_nowrap()
                                                .text_size(px(14.0))
                                                .font_weight(FontWeight::BOLD)
                                                .text_color(tg.text)
                                                .truncate()
                                                .tooltip(move |w, cx| {
                                                    Tooltip::new(hdr_title_tip.clone()).build(w, cx)
                                                })
                                                .child(hdr_title_clean),
                                        )
                                        .child(
                                            div()
                                                .w_full()
                                                .min_w_0()
                                                .overflow_hidden()
                                                .flex()
                                                .items_center()
                                                .gap(px(5.0))
                                                .when(is_peer_online, |el| {
                                                    el.child(
                                                        div()
                                                            .size(px(7.0))
                                                            .rounded_full()
                                                            .bg(hex(0x22C55E))
                                                            .flex_shrink_0(),
                                                    )
                                                })
                                                .child(
                                                    div()
                                                        .flex_1()
                                                        .min_w_0()
                                                        .overflow_hidden()
                                                        .whitespace_nowrap()
                                                        .text_size(px(11.5))
                                                        .font_weight(if is_peer_typing || is_peer_online {
                                                            FontWeight::MEDIUM
                                                        } else {
                                                            FontWeight::NORMAL
                                                        })
                                                        .text_color(if is_peer_typing {
                                                            tg.accent_fg
                                                        } else if is_peer_online {
                                                            hex(0x22C55E)
                                                        } else {
                                                            tg.muted
                                                        })
                                                        .truncate()
                                                        .child(hdr_sub_clean),
                                                ),
                                        ),
                                ),
                        )
                        .child(
                            div()
                                .flex_shrink_0()
                                .flex()
                                .items_center()
                                .gap(px(4.0))
                                .when(hdr_is_left, |el| {
                                    el.child(
                                        div()
                                            .id("tg-hdr-join-now")
                                            .px(px(12.0))
                                            .py(px(5.5))
                                            .rounded_full()
                                            .whitespace_nowrap()
                                            .bg(tg.accent)
                                            .hover(|s| s.opacity(0.92))
                                            .cursor_pointer()
                                            .text_size(px(12.0))
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(tg.accent_ink)
                                            .on_click(move |_, _, cx| {
                                                telegram_actions::join_active_room(
                                                    st_hdr_join.clone(),
                                                    active_pid,
                                                    cx,
                                                );
                                            })
                                            .child("Vào phòng"),
                                    )
                                })
                                .when(!hdr_is_left, |el| {
                                    el.child(
                                        div()
                                            .id("tg-hdr-open-join")
                                            .px(px(11.0))
                                            .py(px(5.0))
                                            .rounded_full()
                                            .whitespace_nowrap()
                                            .bg(hexa(tg.accent_rgb, 0.14))
                                            .hover(|s| s.bg(hexa(tg.accent_rgb, 0.24)))
                                            .cursor_pointer()
                                            .text_size(px(11.5))
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(tg.accent_fg)
                                            .tooltip(|w, cx| {
                                                Tooltip::new("Vào phòng mới bằng @username hoặc link t.me/...")
                                                    .build(w, cx)
                                            })
                                            .on_click(move |_, _, cx| {
                                                st_hdr_open_join.update(cx, |s, cx| {
                                                    s.tg_join_modal_open = true;
                                                    cx.notify();
                                                });
                                            })
                                            .child("Vào phòng"),
                                    )
                                })
                                .when(hdr_is_room && !hdr_is_left, |el| {
                                    el.child(
                                        div()
                                            .id("tg-hdr-leave-room")
                                            .px(px(11.0))
                                            .py(px(5.0))
                                            .rounded_full()
                                            .whitespace_nowrap()
                                            .bg(hexa(0xEF4444, 0.14))
                                            .hover(|s| s.bg(hexa(0xEF4444, 0.24)))
                                            .cursor_pointer()
                                            .text_size(px(11.5))
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(hex(0xEF4444))
                                            .tooltip(|w, cx| {
                                                Tooltip::new("Rời khỏi phòng này").build(w, cx)
                                            })
                                            .on_click(move |_, _, cx| {
                                                st_hdr_leave.update(cx, |s, cx| {
                                                    s.tg_leave_confirm = Some((
                                                        active_pid,
                                                        hdr_leave_title.clone(),
                                                        hdr_is_chan,
                                                    ));
                                                    cx.notify();
                                                });
                                            })
                                            .child("Rời phòng"),
                                    )
                                })
                                .child(
                                    div()
                                        .id("tg-hdr-search")
                                        .size(px(32.0))
                                        .rounded_full()
                                        .bg(if snap.chat_search_open {
                                            hexa(tg.accent_rgb, 0.16)
                                        } else {
                                            gpui::transparent_black()
                                        })
                                        .flex()
                                        .items_center()
                                        .justify_center()
                                        .cursor_pointer()
                                        .hover(|s| s.bg(tg.list_hover))
                                        .tooltip(|w, cx| {
                                            Tooltip::new("Tìm nội dung trò chuyện (Ctrl+F)").build(w, cx)
                                        })
                                        .on_click(move |_, _, cx| {
                                            st_search_tog.update(cx, |s, cx| {
                                                s.tg_chat_search_open = !s.tg_chat_search_open;
                                                if !s.tg_chat_search_open {
                                                    s.tg_chat_search_q.clear();
                                                    s.tg_chat_search_hits.clear();
                                                    s.tg_chat_search_idx = 0;
                                                }
                                                cx.notify();
                                            });
                                        })
                                        .child(icon(
                                            IconKind::Search,
                                            15.5,
                                            if snap.chat_search_open {
                                                tg.accent_fg
                                            } else {
                                                tg.muted
                                            },
                                        )),
                                )
                                .child(
                                    div()
                                        .id("tg-hdr-auto-translate")
                                        .size(px(32.0))
                                        .rounded_full()
                                        .bg(if is_auto_tr {
                                            hexa(tg.accent_rgb, 0.18)
                                        } else {
                                            gpui::transparent_black()
                                        })
                                        .flex()
                                        .items_center()
                                        .justify_center()
                                        .cursor_pointer()
                                        .hover(|s| s.bg(tg.list_hover))
                                        .tooltip(move |w, cx| {
                                            Tooltip::new(if is_auto_tr {
                                                "Đang bật Tự động dịch phòng này (bấm để tắt)"
                                            } else {
                                                "Bật Tự động dịch tin nhắn đến trong phòng này"
                                            })
                                            .build(w, cx)
                                        })
                                        .on_click(move |_, _, cx| {
                                            translate::toggle_auto_translate_room(
                                                st_auto_tr.clone(),
                                                room_key.clone(),
                                                cx,
                                            );
                                        })
                                        .child(icon(
                                            IconKind::Sparkles,
                                            15.5,
                                            if is_auto_tr { tg.accent_fg } else { tg.muted },
                                        )),
                                )
                                .child(
                                    div()
                                        .id("tg-reload-msgs")
                                        .size(px(32.0))
                                        .rounded_full()
                                        .flex()
                                        .items_center()
                                        .justify_center()
                                        .cursor_pointer()
                                        .hover(|s| s.bg(tg.list_hover))
                                        .tooltip(|w, cx| Tooltip::new("Tải lại tin nhắn").build(w, cx))
                                        .on_click(move |_, _, cx| {
                                            telegram_actions::select_dialog(
                                                st_reload_msg.clone(),
                                                active_pid,
                                                cx,
                                            );
                                        })
                                        .child(icon(IconKind::Sync, 15.0, tg.muted)),
                                )
                                .child(
                                    div()
                                        .id("tg-toggle-info")
                                        .size(px(32.0))
                                        .rounded_full()
                                        .bg(if snap.show_info {
                                            hexa(tg.accent_rgb, 0.16)
                                        } else {
                                            gpui::transparent_black()
                                        })
                                        .flex()
                                        .items_center()
                                        .justify_center()
                                        .cursor_pointer()
                                        .hover(|s| s.bg(tg.list_hover))
                                        .tooltip(|w, cx| Tooltip::new("Thông tin & Kho Media").build(w, cx))
                                        .on_click(move |_, _, cx| {
                                            let next = st_info.update(cx, |s, cx| {
                                                s.tg_show_info = !s.tg_show_info;
                                                cx.notify();
                                                (s.tg_show_info, s.tg_info_media_tab)
                                            });
                                            if next.0 {
                                                telegram_actions::load_shared_media(
                                                    st_info.clone(),
                                                    next.1,
                                                    cx,
                                                );
                                            }
                                        })
                                        .child(icon(
                                            IconKind::Info,
                                            16.0,
                                            if snap.show_info {
                                                tg.accent_fg
                                            } else {
                                                tg.muted
                                            },
                                        )),
                                )
                                .child(
                                    div()
                                        .id("tg-hdr-more")
                                        .size(px(32.0))
                                        .rounded_full()
                                        .bg(if snap.header_menu_open {
                                            hexa(tg.accent_rgb, 0.18)
                                        } else {
                                            gpui::transparent_black()
                                        })
                                        .flex()
                                        .items_center()
                                        .justify_center()
                                        .cursor_pointer()
                                        .hover(|s| s.bg(tg.list_hover))
                                        .tooltip(|w, cx| {
                                            Tooltip::new("Tuỳ chọn nhóm / cuộc trò chuyện")
                                                .build(w, cx)
                                        })
                                        .on_mouse_down(
                                            MouseButton::Left,
                                            move |ev: &MouseDownEvent, _, cx| {
                                                cx.stop_propagation();
                                                let pos = ev.position;
                                                st_hdr_more.update(cx, |s, cx| {
                                                    let was = s.tg_header_menu.is_some();
                                                    s.tg_msg_menu = None;
                                                    s.tg_conv_menu = None;
                                                    s.tg_header_menu = if was {
                                                        None
                                                    } else {
                                                        Some((pos.x.into(), pos.y.into()))
                                                    };
                                                    cx.notify();
                                                });
                                            },
                                        )
                                        .child(icon(
                                            IconKind::MoreVert,
                                            16.5,
                                            if snap.header_menu_open {
                                                tg.accent_fg
                                            } else {
                                                tg.muted
                                            },
                                        )),
                                ),
                        ),
                )
                .children(search_bar)
                .children(pinned_bar)
                .child(msg_list)
                .child(footer_el)
                .into_any_element()
        } else {
            div()
                .flex_1()
                .min_w_0()
                .h_full()
                .bg(tg.chat_bg)
                .flex()
                .items_center()
                .justify_center()
                .child(
                    div()
                        .px(px(16.0))
                        .py(px(8.0))
                        .rounded_full()
                        .bg(hexa(0x000000, if snap.pal.is_dark { 0.35 } else { 0.12 }))
                        .text_size(px(13.0))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(hex(0xFFFFFF))
                        .child("Chọn một cuộc trò chuyện Telegram để bắt đầu nhắn tin"),
                )
                .into_any_element()
        };

        // --- Vùng 4: Cột Thông tin phải 296px + 3 tab Shared Media chuẩn Telegram Desktop PC ---
        let right_info = if snap.show_info && snap.rail_tab == 0 {
            active_dialog.map(|dlg| {
                let st_m0 = self.store.clone();
                let st_m1 = self.store.clone();
                let st_m2 = self.store.clone();
                let mut media_list = div()
                    .id("tg-shared-media-scroll")
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .overflow_y_scroll()
                    .flex()
                    .flex_col()
                    .gap(px(6.0));

                if snap.shared_media.is_empty() {
                    media_list = media_list.child(
                        div()
                            .py(px(14.0))
                            .text_size(px(12.0))
                            .text_color(tg.muted)
                            .child("Chưa có mục nào trong danh mục này."),
                    );
                } else {
                    for (mi, item) in snap.shared_media.iter().enumerate() {
                        let st_act = self.store.clone();
                        let pid = item.peer_id;
                        let mid = item.msg_id;
                        let is_img = item.msg_type == "photo";
                        let is_vid = item.msg_type == "video";
                        let is_link_tab = snap.info_media_tab == 2;
                        let thumb_opt = snap.media_thumbs.get(&(pid, mid)).cloned();
                        let label = if !item.file_name.is_empty() {
                            item.file_name.clone()
                        } else if !item.text.trim().is_empty() {
                            item.text.clone()
                        } else {
                            format!("{} #{}", item.msg_type, item.msg_id)
                        };
                        let link_url = item
                            .text
                            .split_whitespace()
                            .find(|w| w.starts_with("http://") || w.starts_with("https://"))
                            .map(str::to_string);
                        let leading_el: AnyElement = if let Some(ref tp) = thumb_opt {
                            let p_str = tp.to_string_lossy();
                            if let Some(arc_img) = crate::ui::common::request_image_for_store(
                                &self.store, &p_str, 96, 0, cx,
                            ) {
                                div()
                                    .size(px(34.0))
                                    .rounded(px(6.0))
                                    .overflow_hidden()
                                    .flex_shrink_0()
                                    .child(
                                        img(ImageSource::Render(arc_img))
                                            .size(px(34.0))
                                            .object_fit(ObjectFit::Cover),
                                    )
                                    .into_any_element()
                            } else {
                                icon(
                                    if is_vid {
                                        IconKind::Video
                                    } else {
                                        IconKind::Image
                                    },
                                    14.0,
                                    tg.accent_fg,
                                )
                                .into_any_element()
                            }
                        } else {
                            icon(
                                if is_link_tab {
                                    IconKind::Link
                                } else if is_img {
                                    IconKind::Image
                                } else if is_vid {
                                    IconKind::Video
                                } else {
                                    IconKind::File
                                },
                                14.0,
                                tg.accent_fg,
                            )
                            .into_any_element()
                        };
                        media_list = media_list.child(
                            div()
                                .id(("tg-shared-item", mi))
                                .w_full()
                                .px(px(8.0))
                                .py(px(7.0))
                                .rounded(px(8.0))
                                .bg(tg.chat_bg)
                                .hover(|s| s.bg(tg.list_hover))
                                .cursor_pointer()
                                .flex()
                                .items_center()
                                .gap(px(8.0))
                                .on_click(move |_, _, cx| {
                                    if is_link_tab {
                                        if let Some(ref u) = link_url {
                                            telegram_actions::open_link_or_tme(
                                                st_act.clone(),
                                                u.clone(),
                                                cx,
                                            );
                                        }
                                    } else if is_img || is_vid {
                                        telegram_actions::open_media_lightbox(
                                            st_act.clone(),
                                            pid,
                                            mid,
                                            is_vid,
                                            cx,
                                        );
                                    } else {
                                        telegram_actions::download_and_save_media(
                                            st_act.clone(),
                                            pid,
                                            mid,
                                            false,
                                            true,
                                            cx,
                                        );
                                    }
                                })
                                .child(leading_el)
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w_0()
                                        .flex()
                                        .flex_col()
                                        .child(
                                            div()
                                                .text_size(px(12.0))
                                                .text_color(tg.text)
                                                .truncate()
                                                .child(label),
                                        )
                                        .child(
                                            div()
                                                .text_size(px(10.0))
                                                .text_color(tg.muted)
                                                .child(fmt_conv_time(item.ts)),
                                        ),
                                ),
                        );
                    }
                }

                div()
                    .w(px(296.0))
                    .h_full()
                    .flex_shrink_0()
                    .bg(tg.list_bg)
                    .border_l_1()
                    .border_color(tg.border)
                    .p(px(14.0))
                    .flex()
                    .flex_col()
                    .items_center()
                    .gap(px(8.0))
                    .child(render_tg_avatar(
                        &self.store,
                        snap.avatars.get(&dlg.peer_id),
                        dlg.peer_id,
                        &dlg.title,
                        dlg.is_saved_messages,
                        dlg.is_group,
                        dlg.is_channel,
                        tg.list_bg,
                        64.0,
                        22.0,
                        cx,
                    ))
                    .child(
                        div()
                            .text_size(px(14.5))
                            .font_weight(FontWeight::BOLD)
                            .text_color(tg.text)
                            .child(dlg.title.clone()),
                    )
                    .when(!dlg.username.is_empty(), |el| {
                        el.child(
                            div()
                                .text_size(px(12.0))
                                .text_color(tg.accent_fg)
                                .child(format!("@{}", dlg.username)),
                        )
                    })
                    .when(!dlg.phone.is_empty(), |el| {
                        el.child(
                            div()
                                .text_size(px(11.5))
                                .text_color(tg.muted)
                                .child(format!("+{}", dlg.phone)),
                        )
                    })
                    .child(
                        div()
                            .w_full()
                            .mt(px(4.0))
                            .pt(px(8.0))
                            .border_t_1()
                            .border_color(tg.border)
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap(px(4.0))
                            .child(
                                div()
                                    .id("tg-info-tab-photo")
                                    .flex_1()
                                    .py(px(5.0))
                                    .rounded(px(7.0))
                                    .bg(if snap.info_media_tab == 0 {
                                        hexa(tg.accent_rgb, 0.16)
                                    } else {
                                        gpui::transparent_black()
                                    })
                                    .flex()
                                    .justify_center()
                                    .cursor_pointer()
                                    .text_size(px(11.5))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(if snap.info_media_tab == 0 {
                                        tg.accent_fg
                                    } else {
                                        tg.muted
                                    })
                                    .on_click(move |_, _, cx| {
                                        telegram_actions::load_shared_media(st_m0.clone(), 0, cx);
                                    })
                                    .child("Ảnh/Video"),
                            )
                            .child(
                                div()
                                    .id("tg-info-tab-doc")
                                    .flex_1()
                                    .py(px(5.0))
                                    .rounded(px(7.0))
                                    .bg(if snap.info_media_tab == 1 {
                                        hexa(tg.accent_rgb, 0.16)
                                    } else {
                                        gpui::transparent_black()
                                    })
                                    .flex()
                                    .justify_center()
                                    .cursor_pointer()
                                    .text_size(px(11.5))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(if snap.info_media_tab == 1 {
                                        tg.accent_fg
                                    } else {
                                        tg.muted
                                    })
                                    .on_click(move |_, _, cx| {
                                        telegram_actions::load_shared_media(st_m1.clone(), 1, cx);
                                    })
                                    .child("Tệp"),
                            )
                            .child(
                                div()
                                    .id("tg-info-tab-link")
                                    .flex_1()
                                    .py(px(5.0))
                                    .rounded(px(7.0))
                                    .bg(if snap.info_media_tab == 2 {
                                        hexa(tg.accent_rgb, 0.16)
                                    } else {
                                        gpui::transparent_black()
                                    })
                                    .flex()
                                    .justify_center()
                                    .cursor_pointer()
                                    .text_size(px(11.5))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(if snap.info_media_tab == 2 {
                                        tg.accent_fg
                                    } else {
                                        tg.muted
                                    })
                                    .on_click(move |_, _, cx| {
                                        telegram_actions::load_shared_media(st_m2.clone(), 2, cx);
                                    })
                                    .child("Liên kết"),
                            ),
                    )
                    .child(media_list)
            })
        } else {
            None
        };

        // Hộp thoại Chuyển tiếp (Forward Modal) khi người dùng chọn Chuyển tiếp từ menu chuột phải
        let forward_modal = snap.forward_msg.clone().map(|fmsg| {
            let st_close = self.store.clone();
            let from_pid = fmsg.peer_id;
            let f_mid = fmsg.msg_id;
            let mut target_list = div()
                .id("tg-fwd-list")
                .max_h(px(340.0))
                .overflow_y_scroll()
                .flex()
                .flex_col()
                .gap(px(4.0));
            for (fi, d) in snap.dialogs.iter().take(60).enumerate() {
                let st_go = self.store.clone();
                let to_pid = d.peer_id;
                target_list = target_list.child(
                    div()
                        .id(("tg-fwd-target", fi))
                        .px(px(10.0))
                        .py(px(8.0))
                        .rounded(px(8.0))
                        .hover(|s| s.bg(tg.list_hover))
                        .cursor_pointer()
                        .flex()
                        .items_center()
                        .gap(px(10.0))
                        .on_click(move |_, _, cx| {
                            telegram_actions::forward_message(
                                st_go.clone(),
                                from_pid,
                                f_mid,
                                to_pid,
                                cx,
                            );
                        })
                        .child(render_tg_avatar(
                            &self.store,
                            snap.avatars.get(&to_pid),
                            to_pid,
                            &d.title,
                            d.is_saved_messages,
                            d.is_group,
                            d.is_channel,
                            tg.list_bg,
                            32.0,
                            12.0,
                            cx,
                        ))
                        .child(
                            div()
                                .flex_1()
                                .text_size(px(13.0))
                                .text_color(tg.text)
                                .truncate()
                                .child(d.title.clone()),
                        ),
                );
            }
            div()
                .id("tg-forward-backdrop")
                .absolute()
                .inset_0()
                .bg(hexa(0x000000, 0.5))
                .flex()
                .items_center()
                .justify_center()
                .child(
                    div()
                        .w(px(380.0))
                        .p(px(16.0))
                        .rounded(px(14.0))
                        .bg(tg.list_bg)
                        .border_1()
                        .border_color(snap.pal.border_strong)
                        .flex()
                        .flex_col()
                        .gap(px(10.0))
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .justify_between()
                                .child(
                                    div()
                                        .text_size(px(14.5))
                                        .font_weight(FontWeight::BOLD)
                                        .text_color(tg.text)
                                        .child("Chuyển tiếp tin nhắn tới…"),
                                )
                                .child(
                                    div()
                                        .id("tg-fwd-close")
                                        .size(px(28.0))
                                        .rounded_full()
                                        .flex()
                                        .items_center()
                                        .justify_center()
                                        .hover(|s| s.bg(tg.list_hover))
                                        .cursor_pointer()
                                        .text_color(tg.muted)
                                        .on_click(move |_, _, cx| {
                                            st_close.update(cx, |s, cx| {
                                                s.tg_forward_msg = None;
                                                cx.notify();
                                            });
                                        })
                                        .child("×"),
                                ),
                        )
                        .child(target_list),
                )
        });

        // Menu trượt nhanh kiểu nút ☰ của Telegram Desktop PC
        let drawer_menu = if self.menu_open {
            let me_name = snap
                .profile
                .as_ref()
                .map(|p| p.display_name())
                .unwrap_or_else(|| "Telegram".into());
            let me_sub = snap
                .profile
                .as_ref()
                .map(|p| {
                    if !p.username.is_empty() {
                        format!("@{}", p.username)
                    } else {
                        p.phone.clone()
                    }
                })
                .unwrap_or_default();
            let saved_peer = snap
                .dialogs
                .iter()
                .find(|d| d.is_saved_messages)
                .map(|d| d.peer_id);
            let st_saved = self.store.clone();
            let st_ct = self.store.clone();
            let st_set = self.store.clone();
            let st_out = self.store.clone();
            Some(
                div()
                    .id("tg-burger-popover")
                    .absolute()
                    .top(px(52.0))
                    .left(px(10.0))
                    .w(px(236.0))
                    .p(px(10.0))
                    .rounded(px(12.0))
                    .bg(tg.list_bg)
                    .border_1()
                    .border_color(snap.pal.border_strong)
                    .flex()
                    .flex_col()
                    .gap(px(4.0))
                    .child(
                        div()
                            .px(px(8.0))
                            .py(px(6.0))
                            .border_b_1()
                            .border_color(tg.border)
                            .flex()
                            .flex_col()
                            .child(
                                div()
                                    .text_size(px(13.0))
                                    .font_weight(FontWeight::BOLD)
                                    .text_color(tg.text)
                                    .child(me_name),
                            )
                            .child(
                                div()
                                    .text_size(px(11.5))
                                    .text_color(tg.muted)
                                    .child(me_sub),
                            ),
                    )
                    .when_some(saved_peer, |el, spid| {
                        el.child(
                            div()
                                .id("tg-menu-saved")
                                .px(px(8.0))
                                .py(px(7.0))
                                .rounded(px(8.0))
                                .hover(|s| s.bg(tg.list_hover))
                                .cursor_pointer()
                                .text_size(px(12.5))
                                .text_color(tg.text)
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.menu_open = false;
                                    st_saved.update(cx, |s, _| s.tg_rail_tab = 0);
                                    telegram_actions::select_dialog(st_saved.clone(), spid, cx);
                                }))
                                .child("Saved Messages (Tin đã lưu)"),
                        )
                    })
                    .child(
                        div()
                            .id("tg-menu-contacts")
                            .px(px(8.0))
                            .py(px(7.0))
                            .rounded(px(8.0))
                            .hover(|s| s.bg(tg.list_hover))
                            .cursor_pointer()
                            .text_size(px(12.5))
                            .text_color(tg.text)
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.menu_open = false;
                                telegram_actions::set_rail_tab(st_ct.clone(), 1, cx);
                            }))
                            .child("Danh bạ Telegram"),
                    )
                    .child(
                        div()
                            .id("tg-menu-accounts")
                            .px(px(8.0))
                            .py(px(7.0))
                            .rounded(px(8.0))
                            .hover(|s| s.bg(tg.list_hover))
                            .cursor_pointer()
                            .text_size(px(12.5))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(tg.accent_fg)
                            .on_click(cx.listener({
                                let st_acc = self.store.clone();
                                move |this, _, _, cx| {
                                    this.menu_open = false;
                                    telegram_actions::tg_open_account_modal(st_acc.clone(), cx);
                                }
                            }))
                            .child("Đa tài khoản Telegram / Mã PIN"),
                    )
                    .child(
                        div()
                            .id("tg-menu-settings")
                            .px(px(8.0))
                            .py(px(7.0))
                            .rounded(px(8.0))
                            .hover(|s| s.bg(tg.list_hover))
                            .cursor_pointer()
                            .text_size(px(12.5))
                            .text_color(tg.text)
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.menu_open = false;
                                st_set.update(cx, |s, cx| {
                                    s.settings_target_tab = Some(6);
                                    s.settings_open = true;
                                    cx.notify();
                                });
                            }))
                            .child("Cài đặt Telegram"),
                    )
                    .child(
                        div()
                            .id("tg-menu-logout")
                            .px(px(8.0))
                            .py(px(7.0))
                            .rounded(px(8.0))
                            .hover(|s| s.bg(tg.list_hover))
                            .cursor_pointer()
                            .text_size(px(12.5))
                            .text_color(snap.pal.danger)
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.menu_open = false;
                                telegram_actions::logout(st_out.clone(), cx);
                            }))
                            .child("Đăng xuất Telegram"),
                    ),
            )
        } else {
            None
        };

        // Hộp thoại Thành viên nhóm / kênh Telegram
        let members_modal = snap.members_modal.clone().map(|(_pid, gtitle)| {
            let st_close = self.store.clone();
            let mut mlist = div()
                .id("tg-members-scroll")
                .max_h(px(380.0))
                .overflow_y_scroll()
                .flex()
                .flex_col()
                .gap(px(4.0));
            if snap.members_loading {
                mlist = mlist.child(
                    div()
                        .py(px(18.0))
                        .text_size(px(12.5))
                        .text_color(tg.muted)
                        .child("Đang tải danh sách thành viên từ Telegram…"),
                );
            } else if snap.members.is_empty() {
                mlist = mlist.child(
                    div()
                        .py(px(18.0))
                        .text_size(px(12.5))
                        .text_color(tg.muted)
                        .child("Không có thành viên hiển thị (kênh hoặc nhóm có thể ẩn danh sách thành viên)."),
                );
            } else {
                for (mi, mem) in snap.members.iter().enumerate() {
                    let st_chat = self.store.clone();
                    let m_clone = mem.clone();
                    let role_badge = match mem.role.as_str() {
                        "creator" => Some(("Chủ nhóm", 0xF59E0B_u32)),
                        "admin" => Some(("Quản trị", tg.accent_rgb)),
                        _ => None,
                    };
                    let sub_txt = if !mem.username.is_empty() {
                        format!("@{}", mem.username)
                    } else if !mem.phone.is_empty() {
                        format!("+{}", mem.phone)
                    } else {
                        String::new()
                    };
                    mlist = mlist.child(
                        div()
                            .id(("tg-member-row", mi))
                            .px(px(10.0))
                            .py(px(7.0))
                            .rounded(px(8.0))
                            .hover(|s| s.bg(tg.list_hover))
                            .cursor_pointer()
                            .flex()
                            .items_center()
                            .gap(px(10.0))
                            .on_click(move |_, _, cx| {
                                telegram_actions::open_member_direct_chat(
                                    st_chat.clone(),
                                    m_clone.clone(),
                                    cx,
                                );
                            })
                            .child(render_tg_avatar(
                                &self.store,
                                snap.avatars.get(&mem.user_id),
                                mem.user_id,
                                &mem.name,
                                false,
                                false,
                                false,
                                tg.list_bg,
                                34.0,
                                12.0,
                                cx,
                            ))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .flex()
                                    .flex_col()
                                    .child(
                                        div()
                                            .flex()
                                            .items_center()
                                            .gap(px(6.0))
                                            .child(
                                                div()
                                                    .text_size(px(13.0))
                                                    .font_weight(FontWeight::SEMIBOLD)
                                                    .text_color(tg.text)
                                                    .truncate()
                                                    .child(mem.name.clone()),
                                            )
                                            .when_some(role_badge, |el, (rlbl, rcol)| {
                                                el.child(
                                                    div()
                                                        .px(px(6.0))
                                                        .py(px(1.0))
                                                        .rounded(px(6.0))
                                                        .bg(hexa(rcol, 0.16))
                                                        .text_size(px(10.0))
                                                        .font_weight(FontWeight::SEMIBOLD)
                                                        .text_color(hex(rcol))
                                                        .child(rlbl),
                                                )
                                            }),
                                    )
                                    .when(!sub_txt.is_empty(), |el| {
                                        el.child(
                                            div()
                                                .text_size(px(11.0))
                                                .text_color(tg.muted)
                                                .child(sub_txt),
                                        )
                                    }),
                            )
                            .child(
                                div()
                                    .text_size(px(11.0))
                                    .text_color(tg.accent_fg)
                                    .child("Nhắn tin"),
                            ),
                    );
                }
            }

            div()
                .id("tg-members-backdrop")
                .absolute()
                .inset_0()
                .bg(hexa(0x000000, 0.5))
                .flex()
                .items_center()
                .justify_center()
                .child(
                    div()
                        .w(px(420.0))
                        .p(px(16.0))
                        .rounded(px(14.0))
                        .bg(tg.list_bg)
                        .border_1()
                        .border_color(snap.pal.border_strong)
                        .flex()
                        .flex_col()
                        .gap(px(10.0))
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .justify_between()
                                .child(
                                    div()
                                        .text_size(px(14.5))
                                        .font_weight(FontWeight::BOLD)
                                        .text_color(tg.text)
                                        .truncate()
                                        .child(format!(
                                            "Thành viên · {} ({})",
                                            gtitle,
                                            snap.members.len()
                                        )),
                                )
                                .child(
                                    div()
                                        .id("tg-members-close")
                                        .size(px(28.0))
                                        .rounded_full()
                                        .flex()
                                        .items_center()
                                        .justify_center()
                                        .hover(|s| s.bg(tg.list_hover))
                                        .cursor_pointer()
                                        .text_color(tg.muted)
                                        .on_click(move |_, _, cx| {
                                            st_close.update(cx, |s, cx| {
                                                s.tg_members_modal = None;
                                                cx.notify();
                                            });
                                        })
                                        .child("×"),
                                ),
                        )
                        .child(mlist),
                )
        });

        // Hộp thoại xác nhận Rời nhóm / Rời kênh / Xoá hội thoại
        let leave_modal = snap.leave_confirm.clone().map(|(lpid, ltitle, is_chan)| {
            let st_cancel = self.store.clone();
            let st_ok = self.store.clone();
            let title_lbl = if is_chan {
                "Rời khỏi kênh Telegram?"
            } else {
                "Rời khỏi nhóm / xoá hội thoại?"
            };
            div()
                .id("tg-leave-backdrop")
                .absolute()
                .inset_0()
                .bg(hexa(0x000000, 0.5))
                .flex()
                .items_center()
                .justify_center()
                .child(
                    div()
                        .w(px(380.0))
                        .p(px(18.0))
                        .rounded(px(14.0))
                        .bg(tg.list_bg)
                        .border_1()
                        .border_color(snap.pal.border_strong)
                        .flex()
                        .flex_col()
                        .gap(px(12.0))
                        .child(
                            div()
                                .text_size(px(15.0))
                                .font_weight(FontWeight::BOLD)
                                .text_color(tg.text)
                                .child(title_lbl),
                        )
                        .child(
                            div()
                                .text_size(px(12.5))
                                .text_color(tg.muted)
                                .whitespace_normal()
                                .child(format!(
                                    "Bạn có chắc chắn muốn rời khỏi / xoá \"{ltitle}\" khỏi danh sách Telegram không?"
                                )),
                        )
                        .child(
                            div()
                                .w_full()
                                .flex()
                                .items_center()
                                .justify_end()
                                .gap(px(8.0))
                                .child(
                                    div()
                                        .id("tg-leave-cancel")
                                        .px(px(14.0))
                                        .py(px(7.0))
                                        .rounded(px(8.0))
                                        .bg(tg.list_hover)
                                        .text_size(px(12.5))
                                        .text_color(tg.text)
                                        .cursor_pointer()
                                        .on_click(move |_, _, cx| {
                                            st_cancel.update(cx, |s, cx| {
                                                s.tg_leave_confirm = None;
                                                cx.notify();
                                            });
                                        })
                                        .child("Huỷ"),
                                )
                                .child(
                                    div()
                                        .id("tg-leave-ok")
                                        .px(px(14.0))
                                        .py(px(7.0))
                                        .rounded(px(8.0))
                                        .bg(snap.pal.danger)
                                        .text_size(px(12.5))
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(hex(0xFFFFFF))
                                        .cursor_pointer()
                                        .on_click(move |_, _, cx| {
                                            telegram_actions::leave_dialog_confirmed(
                                                st_ok.clone(),
                                                lpid,
                                                cx,
                                            );
                                        })
                                        .child("Xác nhận rời"),
                                ),
                        ),
                )
        });

        // Hộp thoại Vào phòng Telegram bằng @username hoặc link mời t.me/...
        let join_modal = if snap.join_modal_open {
            let st_close = self.store.clone();
            let st_go_join = self.store.clone();
            let st_go_prev = self.store.clone();
            let j_inp1 = self.join_input.clone();
            let j_inp2 = self.join_input.clone();
            Some(
                div()
                    .id("tg-join-backdrop")
                    .absolute()
                    .inset_0()
                    .bg(hexa(0x000000, 0.5))
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(
                        div()
                            .w(px(420.0))
                            .p(px(18.0))
                            .rounded(px(14.0))
                            .bg(tg.list_bg)
                            .border_1()
                            .border_color(snap.pal.border_strong)
                            .flex()
                            .flex_col()
                            .gap(px(12.0))
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .justify_between()
                                    .child(
                                        div()
                                            .text_size(px(15.0))
                                            .font_weight(FontWeight::BOLD)
                                            .text_color(tg.text)
                                            .child("Vào phòng / Mở liên kết Telegram"),
                                    )
                                    .child(
                                        div()
                                            .id("tg-join-close")
                                            .size(px(28.0))
                                            .rounded_full()
                                            .flex()
                                            .items_center()
                                            .justify_center()
                                            .hover(|s| s.bg(tg.list_hover))
                                            .cursor_pointer()
                                            .text_color(tg.muted)
                                            .on_click(move |_, _, cx| {
                                                st_close.update(cx, |s, cx| {
                                                    s.tg_join_modal_open = false;
                                                    cx.notify();
                                                });
                                            })
                                            .child("×"),
                                    ),
                            )
                            .child(
                                div()
                                    .text_size(px(12.0))
                                    .text_color(tg.muted)
                                    .whitespace_normal()
                                    .child("Dán @username, đường dẫn công khai (https://t.me/tennhom) hoặc liên kết mời riêng tư (https://t.me/+xxxx):"),
                            )
                            .child(Input::new(&self.join_input))
                            .child(
                                div()
                                    .w_full()
                                    .flex()
                                    .items_center()
                                    .justify_end()
                                    .gap(px(8.0))
                                    .child(
                                        div()
                                            .id("tg-join-preview-btn")
                                            .px(px(12.0))
                                            .py(px(7.5))
                                            .rounded(px(8.0))
                                            .bg(tg.list_hover)
                                            .text_size(px(12.5))
                                            .text_color(tg.text)
                                            .cursor_pointer()
                                            .on_click(move |_, _, cx| {
                                                let raw = j_inp2.read(cx).value().to_string();
                                                telegram_actions::join_or_open_room(
                                                    st_go_prev.clone(),
                                                    raw,
                                                    false,
                                                    cx,
                                                );
                                            })
                                            .child("Mở xem trước"),
                                    )
                                    .child(
                                        div()
                                            .id("tg-join-submit-btn")
                                            .px(px(15.0))
                                            .py(px(7.5))
                                            .rounded(px(8.0))
                                            .bg(tg.accent)
                                            .hover(|s| s.opacity(0.92))
                                            .text_size(px(12.5))
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(tg.accent_ink)
                                            .cursor_pointer()
                                            .on_click(move |_, _, cx| {
                                                let raw = j_inp1.read(cx).value().to_string();
                                                telegram_actions::join_or_open_room(
                                                    st_go_join.clone(),
                                                    raw,
                                                    true,
                                                    cx,
                                                );
                                            })
                                            .child(if snap.join_busy {
                                                "Đang vào phòng…"
                                            } else {
                                                "Vào phòng ngay"
                                            }),
                                    ),
                            ),
                    ),
            )
        } else {
            None
        };

        let account_modal = if snap.account_modal_open {
            Some(self.render_account_modal(
                snap.accounts.clone(),
                snap.account_pin_target.clone(),
                snap.pal,
                tg,
                cx,
            ))
        } else {
            None
        };

        div()
            .relative()
            .flex_1()
            .min_w_0()
            .h_full()
            .flex()
            .flex_row()
            .overflow_hidden()
            .child(dialog_col)
            .child(center_el)
            .children(right_info)
            .children(forward_modal)
            .children(members_modal)
            .children(leave_modal)
            .children(join_modal)
            .children(account_modal)
            .children(drawer_menu)
            .into_any_element()
    }
}
