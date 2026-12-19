//! Giao diện LINE cá nhân Native GPUI kết nối TRỰC TIẾP (hoạt động từ bất cứ đâu giống Zalo):
//! - Khi chưa đăng nhập: màn hình quét QR LINE trực tiếp + hiển thị mã PIN 6 số E2EE.
//! - Khi đã đăng nhập: 2 cột Danh sách hội thoại LINE + Khung chat LINE.

use std::rc::Rc;

use base64::Engine as _;
use gpui::prelude::*;
use gpui::{
    div, img, list, px, uniform_list, AnyElement, App, ClipboardEntry, Context, Entity,
    ExternalPaths, FollowMode, FontWeight, Hsla, ImageSource, ListAlignment, ListOffset,
    ListScrollEvent, ListState, MouseButton, ObjectFit, Render, SharedString, Subscription, Window,
};
use gpui_component::input::{Input, InputEvent, InputState, Textarea, TextareaState};
use gpui_component::tooltip::Tooltip;

use crate::app::line_actions;
use crate::app::store::{AppStore, LineMediaMenuTarget, LineNotifItem};
use crate::ui::common::{avatar_bg, initials};
use crate::ui::icons::{icon, IconKind};
use crate::ui::theme::{hex, hexa, palette};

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

fn fmt_time_hm(ts_ms: i64) -> String {
    let Some(dt) = local_dt(ts_ms) else {
        return String::new();
    };
    format!("{:02}:{:02}", dt.hour(), dt.minute())
}

fn fmt_day_key(ts_ms: i64) -> (i32, u8, u8) {
    let Some(dt) = local_dt(ts_ms) else {
        return (0, 0, 0);
    };
    (dt.year(), dt.month() as u8, dt.day())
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
            return "Hôm nay".to_string();
        }
        if dt.date().next_day() == Some(now_dt.date()) {
            return "Hôm qua".to_string();
        }
    }
    format!("{:02}/{:02}/{}", dt.day(), dt.month() as u8, dt.year())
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
            return "Hôm qua".to_string();
        }
    }
    format!("{:02}/{:02}", dt.day(), dt.month() as u8)
}

fn extract_video_duration(text: &str) -> String {
    let trimmed = text.trim();
    if let Some(rest) = trimmed.strip_prefix("[Video ") {
        if let Some(dur) = rest.strip_suffix(']') {
            return dur.to_string();
        }
    }
    String::new()
}

/// Chuyển chuỗi tiếng Việt sang chữ thường không dấu để lọc nhanh tên người/nhóm khi gõ `@`.
fn fold_vi_ascii_line(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for ch in s.chars().flat_map(|c| c.to_lowercase()) {
        let mapped = match ch {
            'à' | 'á' | 'ạ' | 'ả' | 'ã' | 'â' | 'ầ' | 'ấ' | 'ậ' | 'ẩ' | 'ẫ' | 'ă' | 'ằ'
            | 'ắ' | 'ặ' | 'ẳ' | 'ẵ' => 'a',
            'è' | 'é' | 'ẹ' | 'ẻ' | 'ẽ' | 'ê' | 'ề' | 'ế' | 'ệ' | 'ể' | 'ễ' => 'e',
            'ì' | 'í' | 'ị' | 'ỉ' | 'ĩ' => 'i',
            'ò' | 'ó' | 'ọ' | 'ỏ' | 'õ' | 'ô' | 'ồ' | 'ố' | 'ộ' | 'ổ' | 'ỗ' | 'ơ' | 'ờ'
            | 'ớ' | 'ợ' | 'ở' | 'ỡ' => 'o',
            'ù' | 'ú' | 'ụ' | 'ủ' | 'ũ' | 'ư' | 'ừ' | 'ứ' | 'ự' | 'ử' | 'ữ' => 'u',
            'ỳ' | 'ý' | 'ỵ' | 'ỷ' | 'ỹ' => 'y',
            'đ' => 'd',
            other => other,
        };
        out.push(mapped);
    }
    out
}

/// Trích đoạn `@query` ở cuối bản nháp khi người dùng đang gõ mention trong ô chat LINE.
fn trailing_line_mention_query(draft: &str) -> Option<(usize, &str)> {
    let at = draft.rfind('@')?;
    if at > 0 {
        let prev = draft[..at].chars().next_back()?;
        if prev.is_alphanumeric() || prev == '_' {
            return None;
        }
    }
    let q = &draft[at + 1..];
    if q.contains('\n') || q.chars().count() > 28 {
        return None;
    }
    // Tránh giữ popup mở sau khi đã gõ hơn 2 khoảng trắng (người dùng đã sang câu tiếp theo).
    if q.matches(' ').count() >= 3 {
        return None;
    }
    Some((at, q))
}

/// Dựng ảnh cục bộ LINE đi qua `media_cache` (downscale + LRU + tự `cx.drop_image` trả GPU Atlas),
/// tránh rò rỉ VRAM/RAM vĩnh viễn của `img(PathBuf)` trong GPUI.
#[allow(clippy::too_many_arguments)]
fn render_line_cached_img(
    store: &Entity<AppStore>,
    path: &std::path::Path,
    width_hint: u32,
    w_px: f32,
    h_px: f32,
    fit: ObjectFit,
    pal: crate::ui::theme::Palette,
    cx: &mut App,
) -> AnyElement {
    let src = path.to_string_lossy();
    if let Some(arc_img) = crate::ui::common::request_image_for_store(store, &src, width_hint, 0, cx) {
        img(ImageSource::Render(arc_img))
            .w(px(w_px))
            .h(px(h_px))
            .object_fit(fit)
            .into_any_element()
    } else {
        div()
            .w(px(w_px))
            .h(px(h_px))
            .bg(pal.hover_subtle)
            .flex()
            .items_center()
            .justify_center()
            .child(icon(IconKind::Image, 18.0, pal.muted))
            .into_any_element()
    }
}

/// Dựng ảnh đại diện tròn 100% đồng bộ giữa Zalo và LINE:
/// - Ảnh thật đi qua `media_cache` (`request_avatar_image_for_store` bucket 96px) để có LRU và giải phóng GPU Atlas.
/// - Khi chưa có ảnh thật: nền `avatar_bg` theo tên + chữ viết tắt `initials` (đồng bộ Zalo).
/// - Khi `is_group == true`: gắn thêm huy hiệu tròn nhỏ biểu tượng nhóm (`IconKind::Users`) ở góc dưới-phải.
#[allow(clippy::too_many_arguments)]
fn render_line_avatar(
    store: &Entity<AppStore>,
    av_path: Option<&std::path::PathBuf>,
    name: &str,
    size_px: f32,
    is_group: bool,
    ring_color: Hsla,
    pal: crate::ui::theme::Palette,
    cx: &mut App,
) -> AnyElement {
    let letter = initials(name);
    let bg = avatar_bg(if name.trim().is_empty() { "LINE" } else { name });
    let font_px = (size_px * 0.40).clamp(9.0, 22.0);
    let loaded_av = av_path.and_then(|p| {
        let s = p.to_string_lossy();
        let bucket = if size_px >= 64.0 { 160 } else { 96 };
        crate::ui::common::request_avatar_image_for_store(store, &s, bucket, cx)
    });
    let circle = if let Some(arc_img) = loaded_av {
        div()
            .size(px(size_px))
            .rounded_full()
            .overflow_hidden()
            .bg(bg)
            .child(
                img(ImageSource::Render(arc_img))
                    .size(px(size_px))
                    .rounded_full()
                    .object_fit(ObjectFit::Cover),
            )
    } else {
        div()
            .size(px(size_px))
            .rounded_full()
            .bg(bg)
            .flex()
            .items_center()
            .justify_center()
            .text_color(hex(0xffffff))
            .text_size(px(font_px))
            .font_weight(FontWeight::SEMIBOLD)
            .child(letter)
    };

    let mut wrap = div()
        .relative()
        .flex_shrink_0()
        .size(px(size_px))
        .child(circle);

    if is_group {
        let badge_sz = (size_px * 0.38).clamp(13.0, 18.0);
        let icon_sz = (badge_sz * 0.60).clamp(8.0, 11.5);
        wrap = wrap.child(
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
                .child(icon(IconKind::Users, icon_sz, pal.accent_ink)),
        );
    }

    let _ = pal;
    wrap.into_any_element()
}

/// Tìm đường dẫn `http://` hoặc `https://` đầu tiên trong văn bản tin nhắn LINE.
fn extract_first_url(text: &str) -> Option<String> {
    for tok in text.split_whitespace() {
        let trimmed = tok.trim_matches(|c: char| matches!(c, '(' | ')' | '[' | ']' | '<' | '>' | '"' | '\'' | ',' | ';'));
        if trimmed.starts_with("https://") || trimmed.starts_with("http://") {
            return Some(trimmed.to_string());
        }
    }
    None
}

/// Dựng 1 dòng văn bản LINE có tô nổi bật `@Tất cả`/`@Tên` và bấm mở được đường dẫn `https://...`.
fn render_line_single_line_rich(
    line: &str,
    _mine: bool,
    pal: crate::ui::theme::Palette,
    line_key: usize,
) -> AnyElement {
    let base_fg = pal.text;
    if !line.contains('@') && !line.contains("http://") && !line.contains("https://") {
        return div()
            .text_size(px(13.5))
            .line_height(px(19.5))
            .text_color(base_fg)
            .child(if line.is_empty() { " ".to_string() } else { line.to_string() })
            .into_any_element();
    }
    let mention_bg = pal.accent_soft;
    let mention_fg = pal.accent_fg;
    let link_fg = pal.accent_fg;

    #[derive(Clone)]
    enum Seg {
        Plain(String),
        Mention(String),
        Url(String),
    }

    let mut segs: Vec<Seg> = Vec::new();
    let mut cursor = 0usize;
    let mut scan = 0usize;
    while scan < line.len() {
        let next_at = line[scan..].find('@').map(|i| scan + i);
        let next_http = line[scan..]
            .find("https://")
            .or_else(|| line[scan..].find("http://"))
            .map(|i| scan + i);
        let pick_url = match (next_at, next_http) {
            (Some(a), Some(u)) => u < a,
            (None, Some(_)) => true,
            _ => false,
        };
        if let Some(u_start) = next_http.filter(|_| pick_url) {
            let rest = &line[u_start..];
            let u_len = rest
                .find(|c: char| c.is_whitespace() || matches!(c, '"' | '\'' | '<' | '>'))
                .unwrap_or(rest.len());
            let mut u_end = u_start + u_len;
            while u_end > u_start
                && matches!(
                    line[..u_end].chars().next_back(),
                    Some('.' | ',' | ';' | ')' | ']')
                )
            {
                u_end -= 1;
            }
            if u_end > u_start + 8 {
                if u_start > cursor {
                    segs.push(Seg::Plain(line[cursor..u_start].to_string()));
                }
                segs.push(Seg::Url(line[u_start..u_end].to_string()));
                cursor = u_end;
                scan = u_end;
            } else {
                scan = u_start + 4;
            }
            continue;
        }
        let Some(at_idx) = next_at else {
            break;
        };
        let left_ok = at_idx == 0
            || line[..at_idx]
                .chars()
                .next_back()
                .is_none_or(|c| !c.is_alphanumeric() && c != '_');
        if !left_ok {
            scan = at_idx + 1;
            continue;
        }
        let rest = &line[at_idx + 1..];
        let mut end_b: Option<usize> = None;
        for all_tok in ["Tất cả", "tất cả", "Mọi người", "All", "all"] {
            if rest.len() >= all_tok.len()
                && rest.is_char_boundary(all_tok.len())
                && rest[..all_tok.len()].eq_ignore_ascii_case(all_tok)
            {
                let cand = at_idx + 1 + all_tok.len();
                let right_ok = cand >= line.len()
                    || line[cand..]
                        .chars()
                        .next()
                        .is_none_or(|c| !c.is_alphanumeric() && c != '_');
                if right_ok {
                    end_b = Some(cand);
                    break;
                }
            }
        }
        if end_b.is_none() {
            let mut len = 0usize;
            for ch in rest.chars() {
                if ch.is_alphanumeric() || ch == '_' || ch == '.' || ch == '-' {
                    len += ch.len_utf8();
                } else {
                    break;
                }
            }
            if len > 0 {
                end_b = Some(at_idx + 1 + len);
            }
        }
        if let Some(eb) = end_b {
            if at_idx > cursor {
                segs.push(Seg::Plain(line[cursor..at_idx].to_string()));
            }
            segs.push(Seg::Mention(line[at_idx..eb].to_string()));
            cursor = eb;
            scan = eb;
        } else {
            scan = at_idx + 1;
        }
    }
    if cursor < line.len() {
        segs.push(Seg::Plain(line[cursor..].to_string()));
    }
    if segs.iter().all(|s| matches!(s, Seg::Plain(_))) {
        return div()
            .text_size(px(13.5))
            .line_height(px(19.5))
            .text_color(base_fg)
            .child(line.to_string())
            .into_any_element();
    }

    let mut row = div()
        .flex()
        .flex_wrap()
        .items_center()
        .gap_x(px(2.0))
        .text_size(px(13.5))
        .line_height(px(19.5))
        .text_color(base_fg);
    for (si, seg) in segs.into_iter().enumerate() {
        match seg {
            Seg::Plain(s) => row = row.child(s),
            Seg::Mention(s) => {
                row = row.child(
                    div()
                        .px(px(4.5))
                        .py(px(0.5))
                        .rounded(px(5.0))
                        .bg(mention_bg)
                        .text_color(mention_fg)
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(s),
                );
            }
            Seg::Url(u) => {
                let u_open = u.clone();
                row = row.child(
                    div()
                        .id(SharedString::from(format!("line-lnk-{line_key}-{si}")))
                        .text_color(link_fg)
                        .underline()
                        .cursor_pointer()
                        .on_click(move |_, _, cx| {
                            cx.stop_propagation();
                            let _ = open::that(&u_open);
                        })
                        .child(u),
                );
            }
        }
    }
    row.into_any_element()
}

/// Hiển thị tin nhắn chữ LINE: giữ nguyên xuống dòng nhiều dòng (`\n`), tô nổi bật `@tag` và bấm mở URL.
fn render_line_text_with_mentions(
    text: &str,
    mine: bool,
    pal: crate::ui::theme::Palette,
    msg_key: usize,
) -> AnyElement {
    if !text.contains('\n') {
        return render_line_single_line_rich(text, mine, pal, msg_key * 100);
    }
    let mut col = div().flex().flex_col().gap(px(1.5));
    for (li, raw_line) in text.split('\n').enumerate() {
        let clean = raw_line.trim_end_matches('\r');
        col = col.child(render_line_single_line_rich(
            clean,
            mine,
            pal,
            msg_key * 100 + li,
        ));
    }
    col.into_any_element()
}

/// Gom toàn bộ mục `@mention` hợp lệ trong chuỗi tin nhắn trước khi gửi sang LINE:
/// gồm các mục đã chọn từ popup `@` và cả trường hợp người dùng tự gõ tay `@Tất cả` / `@<Tên>`.
fn collect_line_mentions_for_send(
    text: &str,
    pending: &[line_app::LineMentionTarget],
    members: &[line_app::LineContact],
    active_conv: Option<&line_app::LineConversation>,
    is_group: bool,
) -> Vec<line_app::LineMentionTarget> {
    if !text.contains('@') {
        return Vec::new();
    }
    let mut out: Vec<line_app::LineMentionTarget> = Vec::new();
    let mut seen_keys: std::collections::HashSet<String> = std::collections::HashSet::new();

    for p in pending {
        let key = if p.is_all {
            "__ALL__".to_string()
        } else {
            p.mid.clone()
        };
        if seen_keys.insert(key) {
            out.push(p.clone());
        }
    }
    if is_group {
        for all_tok in ["@Tất cả", "@tất cả", "@All", "@all", "@Mọi người"] {
            if text.contains(all_tok) && seen_keys.insert("__ALL__".to_string()) {
                out.push(line_app::LineMentionTarget {
                    mid: String::new(),
                    name: all_tok.trim_start_matches('@').to_string(),
                    is_all: true,
                });
                break;
            }
        }
        let mut sorted_m: Vec<&line_app::LineContact> = members
            .iter()
            .filter(|m| !m.mid.trim().is_empty() && !m.name.trim().is_empty())
            .collect();
        sorted_m.sort_by(|a, b| b.name.len().cmp(&a.name.len()));
        for m in sorted_m {
            let needle = format!("@{}", m.name.trim());
            if text.contains(&needle) && seen_keys.insert(m.mid.clone()) {
                out.push(line_app::LineMentionTarget {
                    mid: m.mid.clone(),
                    name: m.name.trim().to_string(),
                    is_all: false,
                });
            }
        }
    } else if let Some(conv) = active_conv {
        if !conv.id.trim().is_empty() && !conv.name.trim().is_empty() {
            let needle = format!("@{}", conv.name.trim());
            if text.contains(&needle) && seen_keys.insert(conv.id.clone()) {
                out.push(line_app::LineMentionTarget {
                    mid: conv.id.clone(),
                    name: conv.name.trim().to_string(),
                    is_all: false,
                });
            }
        }
    }
    out
}

enum LineChatRow {
    TopPad,
    LoadOlder,
    UnreadDivider,
    DaySep(String),
    Message { idx: usize, same_cluster: bool },
    BottomPad,
}

pub struct LineWorkspaceView {
    store: Entity<AppStore>,
    draft_input: Entity<TextareaState>,
    search_input: Entity<InputState>,
    chat_search_input: Entity<InputState>,
    album_title_input: Entity<InputState>,
    group_name_input: Entity<InputState>,
    pin_input: Entity<InputState>,
    old_pin_input: Entity<InputState>,
    msg_list_state: ListState,
    msg_scrolled_up: bool,
    prev_chat_id: Option<String>,
    prev_entry_count: usize,
    prev_first_msg_id: String,
    prev_search_focus_ix: Option<usize>,
    last_scroll_seq: u64,
    qr_cache_b64: String,
    qr_cache_img: Option<std::sync::Arc<gpui::RenderImage>>,
    mention_sel_idx: usize,
    mention_dismissed_at: Option<usize>,
    pending_mentions: Vec<line_app::LineMentionTarget>,
    recalled_expanded: std::collections::HashSet<String>,
    emoji_tab: usize,
    new_chat_mode: u8,
    selected_group_mids: std::collections::HashSet<String>,
    loaded_rename_key: Option<String>,
    screenshot_hide_window: bool,
    screenshot_monitors: Vec<crate::system::screenshot::MonitorInfo>,
    _subs: Vec<Subscription>,
}

impl LineWorkspaceView {
    pub fn new(store: Entity<AppStore>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let draft_input = cx.new(|cx| {
            TextareaState::new(window, cx)
                .auto_grow(2, 6)
                .soft_wrap(true)
                .submit_on_enter(true)
                .placeholder("Nhập tin nhắn LINE… (Shift+Enter xuống dòng · gõ @ để tag tên)")
        });
        let search_input = cx.new(|cx| {
            InputState::new(window, cx).placeholder("Tìm hội thoại hoặc tin nhắn…")
        });
        let chat_search_input = cx.new(|cx| {
            InputState::new(window, cx).placeholder("Tìm tin nhắn trong phòng chat này…")
        });
        let album_title_input = cx.new(|cx| {
            InputState::new(window, cx).placeholder("Nhập tên Album mới…")
        });
        let group_name_input = cx.new(|cx| {
            InputState::new(window, cx).placeholder("Nhập tên nhóm / tên mới…")
        });
        let pin_input = cx.new(|cx| {
            InputState::new(window, cx).placeholder("Nhập mã PIN 6 chữ số…")
        });
        let old_pin_input = cx.new(|cx| {
            InputState::new(window, cx).placeholder("Mã PIN cũ (để trống nếu đặt lần đầu)…")
        });

        let mut subs = Vec::new();
        subs.push(cx.observe(&store, |_, _, cx| cx.notify()));

        subs.push(cx.subscribe_in(
            &draft_input,
            window,
            move |this, input, ev: &InputEvent, window, cx| match ev {
                InputEvent::Change => {
                    let draft = input.read(cx).value().to_string();
                    let cur_at = trailing_line_mention_query(&draft).map(|(at, _)| at);
                    if cur_at != this.mention_dismissed_at {
                        this.mention_dismissed_at = None;
                    }
                    this.mention_sel_idx = 0;
                    cx.notify();
                }
                InputEvent::PressEnter { secondary, shift } => {
                    if input.read(cx).is_composing() {
                        return;
                    }
                    if !*shift && !*secondary && this.try_accept_active_mention(window, cx) {
                        return;
                    }
                    if !*shift || *secondary {
                        this.send_current_draft(window, cx);
                    }
                }
                _ => {}
            },
        ));

        let st_search = store.clone();
        subs.push(cx.subscribe_in(
            &search_input,
            window,
            move |_this, input, ev: &InputEvent, _window, cx| {
                if matches!(ev, InputEvent::Change | InputEvent::PressEnter { .. }) {
                    let q = input.read(cx).value().to_string();
                    line_actions::line_search_update(st_search.clone(), q, cx);
                }
            },
        ));

        let st_csearch = store.clone();
        subs.push(cx.subscribe_in(
            &chat_search_input,
            window,
            move |_this, input, ev: &InputEvent, _window, cx| {
                if matches!(ev, InputEvent::Change | InputEvent::PressEnter { .. }) {
                    let q = input.read(cx).value().to_string();
                    st_csearch.update(cx, |s, cx| {
                        if s.line_chat_search_q != q {
                            s.line_chat_search_q = q;
                            s.line_chat_search_idx = 0;
                            cx.notify();
                        }
                    });
                }
            },
        ));

        // Danh sách tin nhắn LINE ảo hoá (chỉ dựng các dòng đang thấy trong viewport — giống Zalo),
        // triệt tiêu hoàn toàn hiện tượng nhấp nháy ảnh/video khi phòng chat có hàng trăm ảnh.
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
            draft_input,
            search_input,
            chat_search_input,
            album_title_input,
            group_name_input,
            pin_input,
            old_pin_input,
            msg_list_state,
            msg_scrolled_up: false,
            prev_chat_id: None,
            prev_entry_count: 0,
            prev_first_msg_id: String::new(),
            prev_search_focus_ix: None,
            last_scroll_seq: 0,
            qr_cache_b64: String::new(),
            qr_cache_img: None,
            mention_sel_idx: 0,
            mention_dismissed_at: None,
            pending_mentions: Vec::new(),
            recalled_expanded: std::collections::HashSet::new(),
            emoji_tab: 0,
            new_chat_mode: 0,
            selected_group_mids: std::collections::HashSet::new(),
            loaded_rename_key: None,
            screenshot_hide_window: true,
            screenshot_monitors: Vec::new(),
            _subs: subs,
        }
    }

    fn append_to_draft(&mut self, snippet: &str, window: &mut Window, cx: &mut Context<Self>) {
        let cur = self.draft_input.read(cx).value().to_string();
        let next = format!("{cur}{snippet}");
        self.draft_input.update(cx, |i, cx| {
            i.set_value(next, window, cx);
            i.focus(window, cx);
        });
        cx.notify();
    }

    /// Tính danh sách ứng viên `@tag` cho ô soạn tin LINE hiện tại (hỗ trợ cả Nhóm với `@Tất cả` lẫn 1-1).
    fn compute_mention_candidates(
        &self,
        draft: &str,
        is_group: bool,
        members: &[line_app::LineContact],
        active_conv: Option<&line_app::LineConversation>,
    ) -> Option<(usize, String, bool, Vec<line_app::LineContact>)> {
        let (at, q) = trailing_line_mention_query(draft)?;
        if self.mention_dismissed_at == Some(at) {
            return None;
        }
        let ql = q.to_lowercase();
        let q_ascii = fold_vi_ascii_line(q);
        let include_all = is_group
            && (ql.is_empty()
                || "all".starts_with(&ql)
                || "tất cả".contains(&ql)
                || "mọi người".contains(&ql)
                || (!q_ascii.is_empty()
                    && ("tat ca".contains(&q_ascii) || "moi nguoi".contains(&q_ascii))));

        let pool: Vec<line_app::LineContact> = if is_group {
            members.to_vec()
        } else if let Some(c) = active_conv {
            vec![line_app::LineContact {
                mid: c.id.clone(),
                name: c.name.clone(),
                avatar: c.avatar.clone(),
            }]
        } else {
            Vec::new()
        };

        let mut list: Vec<line_app::LineContact> = pool
            .into_iter()
            .filter(|m| !m.name.trim().is_empty())
            .filter(|m| {
                ql.is_empty()
                    || m.name.to_lowercase().contains(&ql)
                    || (!q_ascii.is_empty() && fold_vi_ascii_line(&m.name).contains(&q_ascii))
            })
            .collect();
        if !ql.is_empty() {
            list.sort_by_key(|m| {
                let nl = m.name.to_lowercase();
                let na = fold_vi_ascii_line(&m.name);
                let starts = nl.starts_with(&ql) || (!q_ascii.is_empty() && na.starts_with(&q_ascii));
                let word_starts = nl.split_whitespace().any(|w| w.starts_with(&ql))
                    || (!q_ascii.is_empty()
                        && na.split_whitespace().any(|w| w.starts_with(&q_ascii)));
                if starts {
                    0u8
                } else if word_starts {
                    1u8
                } else {
                    2u8
                }
            });
        }
        list.truncate(7);
        if !include_all && list.is_empty() {
            None
        } else {
            Some((at, q.to_string(), include_all, list))
        }
    }

    fn accept_mention_candidate(
        &mut self,
        at_byte: usize,
        target: line_app::LineMentionTarget,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let cur = self.draft_input.read(cx).value().to_string();
        let prefix = if at_byte <= cur.len() && cur.is_char_boundary(at_byte) {
            &cur[..at_byte]
        } else {
            cur.as_str()
        };
        let label = if target.is_all {
            "Tất cả".to_string()
        } else {
            target.name.trim().to_string()
        };
        let next = format!("{prefix}@{label} ");
        self.pending_mentions.push(line_app::LineMentionTarget {
            mid: target.mid,
            name: label,
            is_all: target.is_all,
        });
        self.mention_sel_idx = 0;
        self.mention_dismissed_at = None;
        self.draft_input.update(cx, |inp, cx| {
            inp.set_value(next, window, cx);
        });
        cx.notify();
    }

    fn try_accept_active_mention(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let draft = self.draft_input.read(cx).value().to_string();
        let (is_group, members, active_conv) = {
            let s = self.store.read(cx);
            let conv = s
                .line_active_chat
                .as_ref()
                .and_then(|cid| s.line_conversations.iter().find(|c| &c.id == cid))
                .cloned();
            let is_g = conv.as_ref().map(|c| c.is_group).unwrap_or(false);
            (is_g, s.line_group_members.clone(), conv)
        };
        let Some((at, _q, include_all, list)) =
            self.compute_mention_candidates(&draft, is_group, &members, active_conv.as_ref())
        else {
            return false;
        };
        let total = usize::from(include_all) + list.len();
        if total == 0 {
            return false;
        }
        let idx = self.mention_sel_idx.min(total - 1);
        let target = if include_all && idx == 0 {
            line_app::LineMentionTarget {
                mid: String::new(),
                name: "Tất cả".to_string(),
                is_all: true,
            }
        } else {
            let m = &list[idx - usize::from(include_all)];
            line_app::LineMentionTarget {
                mid: m.mid.clone(),
                name: m.name.clone(),
                is_all: false,
            }
        };
        self.accept_mention_candidate(at, target, window, cx);
        true
    }

    fn send_current_draft(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let txt = self.draft_input.read(cx).value().to_string();
        let has_pending = !self.store.read(cx).line_pending_attachments.is_empty();
        if txt.trim().is_empty() && !has_pending {
            return;
        }
        let (is_group, members, active_conv) = {
            let s = self.store.read(cx);
            let conv = s
                .line_active_chat
                .as_ref()
                .and_then(|cid| s.line_conversations.iter().find(|c| &c.id == cid))
                .cloned();
            let is_g = conv.as_ref().map(|c| c.is_group).unwrap_or(false);
            (is_g, s.line_group_members.clone(), conv)
        };
        let mentions = collect_line_mentions_for_send(
            &txt,
            &self.pending_mentions,
            &members,
            active_conv.as_ref(),
            is_group,
        );
        self.pending_mentions.clear();
        self.mention_sel_idx = 0;
        self.mention_dismissed_at = None;
        self.draft_input.update(cx, |i, cx| {
            i.set_value(String::new(), window, cx);
        });
        line_actions::line_send_pending_and_text(self.store.clone(), txt, mentions, cx);
    }

    fn decode_qr_image(&mut self, b64: &str) -> Option<std::sync::Arc<gpui::RenderImage>> {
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
        let render_img = std::sync::Arc::new(gpui::RenderImage::new(smallvec::smallvec![frame]));
        self.qr_cache_b64 = b64.to_string();
        self.qr_cache_img = Some(render_img.clone());
        Some(render_img)
    }

    fn render_login_screen(
        &mut self,
        status_msg: String,
        qr_b64: Option<String>,
        qr_pin: String,
        qr_busy: bool,
        pal: crate::ui::theme::Palette,
    ) -> AnyElement {
        let st_qr = self.store.clone();
        let has_qr = qr_b64.is_some();
        let qr_render = qr_b64.as_deref().and_then(|b| self.decode_qr_image(b));

        let mut card = div()
            .w(px(440.0))
            .p(px(26.0))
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
                    .rounded(px(16.0))
                    .bg(pal.accent)
                    .flex()
                    .items_center()
                    .justify_center()
                    .text_size(px(16.0))
                    .font_weight(FontWeight::BOLD)
                    .text_color(pal.accent_ink)
                    .child("LINE"),
            )
            .child(
                div()
                    .text_size(px(18.0))
                    .font_weight(FontWeight::BOLD)
                    .text_color(pal.text)
                    .child("Đăng nhập LINE Cá Nhân"),
            )
            .child(
                div()
                    .text_size(px(12.0))
                    .text_color(pal.muted)
                    .child("Kết nối trực tiếp máy chủ LINE · Hoạt động từ bất cứ đâu giống Zalo"),
            )
            .child(
                div()
                    .px(px(10.0))
                    .py(px(5.5))
                    .rounded(px(8.0))
                    .bg(hexa(pal.accent_rgb, 0.14))
                    .text_size(px(12.0))
                    .text_color(pal.accent_fg)
                    .child(if status_msg.is_empty() {
                        "Bấm Tạo mã QR rồi quét bằng app LINE trên điện thoại".to_string()
                    } else {
                        status_msg
                    }),
            );

        if let Some(qr_img) = qr_render {
            card = card.child(
                div()
                    .p(px(10.0))
                    .rounded(px(12.0))
                    .bg(gpui::rgb(0xffffff))
                    .border_1()
                    .border_color(pal.border)
                    .child(
                        img(ImageSource::Render(qr_img))
                            .size(px(216.0))
                            .object_fit(ObjectFit::Contain),
                    ),
            );
        }

        if !qr_pin.is_empty() {
            card = card.child(
                div()
                    .w_full()
                    .p(px(12.0))
                    .rounded(px(10.0))
                    .bg(hexa(pal.accent_rgb, 0.15))
                    .border_1()
                    .border_color(pal.accent)
                    .flex()
                    .flex_col()
                    .items_center()
                    .gap(px(4.0))
                    .child(
                        div()
                            .text_size(px(12.0))
                            .text_color(pal.text)
                            .child("Nhập mã 6 số này vào app LINE trên điện thoại:"),
                    )
                    .child(
                        div()
                            .text_size(px(28.0))
                            .font_weight(FontWeight::BOLD)
                            .text_color(pal.accent_fg)
                            .child(qr_pin),
                    ),
            );
        }

        card = card.child(
            div()
                .id("line-btn-qr-start")
                .px(px(18.0))
                .py(px(9.5))
                .rounded(px(10.0))
                .bg(pal.accent)
                .text_size(px(13.0))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(pal.accent_ink)
                .cursor_pointer()
                .hover(|s| s.opacity(0.9))
                .on_click(move |_, _, cx| {
                    cx.stop_propagation();
                    line_actions::line_start_qr(st_qr.clone(), cx);
                })
                .child(if qr_busy {
                    "Đang tạo mã QR…"
                } else if has_qr {
                    "Tạo mã QR mới"
                } else {
                    "Tạo mã QR đăng nhập LINE"
                }),
        );

        div()
            .flex_1()
            .h_full()
            .bg(pal.chat_bg)
            .flex()
            .items_center()
            .justify_center()
            .child(card)
            .into_any_element()
    }

    fn render_media_gallery(
        &self,
        pal: crate::ui::theme::Palette,
        kind: String,
        items: Vec<line_app::LineMessage>,
        media_thumbs: std::collections::HashMap<String, std::path::PathBuf>,
        selected_imgs: std::collections::HashSet<String>,
        cx: &mut App,
    ) -> AnyElement {
        let st_close = self.store.clone();
        let st_dl = self.store.clone();
        let sel_count = selected_imgs.len();

        let mut tabs = div().flex().items_center().gap(px(4.0)).px(px(10.0)).py(px(6.0));
        for (k, lbl) in [
            ("media", "Ảnh/Video"),
            ("file", "Tệp"),
            ("link", "Liên kết"),
            ("all", "Tất cả"),
        ] {
            let st_t = self.store.clone();
            let ks = k.to_string();
            let active = kind == k || (k == "media" && (kind == "image" || kind == "video"));
            tabs = tabs.child(
                div()
                    .id(SharedString::from(format!("line-gal-tab-{k}")))
                    .flex_1()
                    .py(px(4.0))
                    .rounded(px(7.0))
                    .bg(if active {
                        hexa(pal.accent_rgb, 0.16)
                    } else {
                        gpui::transparent_black()
                    })
                    .flex()
                    .items_center()
                    .justify_center()
                    .text_size(px(11.5))
                    .font_weight(if active {
                        FontWeight::SEMIBOLD
                    } else {
                        FontWeight::NORMAL
                    })
                    .text_color(if active {
                        pal.accent_fg
                    } else {
                        pal.muted
                    })
                    .cursor_pointer()
                    .on_click(move |_, _, cx| {
                        cx.stop_propagation();
                        line_actions::line_open_media_gallery(st_t.clone(), ks.clone(), cx);
                    })
                    .child(lbl),
            );
        }

        let items_len = items.len();
        let is_media_grid = kind == "media" || kind == "image" || kind == "video";
        let grid: AnyElement = if items.is_empty() {
            div()
                .flex_1()
                .min_h(px(0.0))
                .p(px(16.0))
                .text_size(px(12.5))
                .text_color(pal.muted)
                .child(if kind == "link" {
                    "Chưa có đường dẫn (liên kết) nào trong phòng chat này."
                } else {
                    "Chưa có Ảnh / Video / Tệp nào trong phòng chat này."
                })
                .into_any_element()
        } else if is_media_grid {
            // Lưới 2 cột ảo hoá (`uniform_list`) — chỉ dựng các hàng ảnh đang hiển thị trên màn hình
            // và dùng `width_hint = 160` vào pool thumbnail nhỏ để không tranh chỗ ảnh khung chat.
            let row_count = items_len.div_ceil(2);
            let items_rc = Rc::new(items);
            let thumbs_rc = Rc::new(media_thumbs);
            let sel_rc = Rc::new(selected_imgs);
            let store_gal = self.store.clone();
            let vlist = uniform_list("line-gal-media-vlist", row_count, move |range, _window, cx| {
                let mut rows_out = Vec::with_capacity(range.len());
                for r in range {
                    let mut row_el = div()
                        .w_full()
                        .h(px(140.0))
                        .px(px(10.0))
                        .pb(px(8.0))
                        .flex()
                        .items_start()
                        .gap(px(8.0));
                    for col in 0..2usize {
                        let idx = r * 2 + col;
                        let Some(m) = items_rc.get(idx) else {
                            continue;
                        };
                        let thumb = thumbs_rc.get(&m.id).cloned();
                        let is_img = m.msg_type == "image";
                        let is_vid = m.msg_type == "video";
                        let is_sel = sel_rc.contains(&m.id);
                        let st_act = store_gal.clone();
                        let st_r = store_gal.clone();
                        let mid1 = m.id.clone();
                        let mid_r = m.id.clone();
                        let url1 = m.media_url.clone();
                        let url_r = m.media_url.clone();
                        let mtype = m.msg_type.clone();

                        let preview: AnyElement = if let Some(p) = thumb {
                            div()
                                .relative()
                                .size(px(132.0))
                                .rounded(px(9.0))
                                .overflow_hidden()
                                .child(render_line_cached_img(
                                    &store_gal,
                                    &p,
                                    160,
                                    132.0,
                                    132.0,
                                    ObjectFit::Cover,
                                    pal,
                                    cx,
                                ))
                                .when(is_vid, |el| {
                                    el.child(
                                        div()
                                            .absolute()
                                            .inset_0()
                                            .bg(hexa(0x000000, 0.25))
                                            .flex()
                                            .items_center()
                                            .justify_center()
                                            .child(
                                                div()
                                                    .size(px(32.0))
                                                    .rounded_full()
                                                    .bg(hexa(0x000000, 0.65))
                                                    .flex()
                                                    .items_center()
                                                    .justify_center()
                                                    .text_size(px(13.0))
                                                    .text_color(hexa(0xffffff, 1.0))
                                                    .child("▶"),
                                            ),
                                    )
                                })
                                .when(is_sel, |el| {
                                    el.child(
                                        div()
                                            .absolute()
                                            .top(px(6.0))
                                            .right(px(6.0))
                                            .size(px(20.0))
                                            .rounded_full()
                                            .bg(pal.accent)
                                            .flex()
                                            .items_center()
                                            .justify_center()
                                            .text_size(px(11.0))
                                            .font_weight(FontWeight::BOLD)
                                            .text_color(pal.accent_ink)
                                            .child("✓"),
                                    )
                                })
                                .into_any_element()
                        } else {
                            div()
                                .size(px(132.0))
                                .px(px(10.0))
                                .rounded(px(9.0))
                                .bg(pal.chat_bg)
                                .border_1()
                                .border_color(pal.border)
                                .flex()
                                .items_center()
                                .justify_center()
                                .text_size(px(11.5))
                                .text_color(pal.muted)
                                .truncate()
                                .child(if m.text.trim().is_empty() {
                                    if is_vid { "[Video]".to_string() } else { "[Ảnh]".to_string() }
                                } else {
                                    m.text.clone()
                                })
                                .into_any_element()
                        };

                        row_el = row_el.child(
                            div()
                                .id(SharedString::from(format!("line-gal-open-{idx}")))
                                .rounded(px(9.0))
                                .border_1()
                                .border_color(if is_sel {
                                    pal.accent
                                } else {
                                    gpui::transparent_black()
                                })
                                .cursor_pointer()
                                .on_mouse_down(MouseButton::Right, move |ev, _, cx| {
                                    if is_img || is_vid {
                                        cx.stop_propagation();
                                        let x = f32::from(ev.position.x) as f64;
                                        let y = f32::from(ev.position.y) as f64;
                                        st_r.update(cx, |s, cx| {
                                            s.close_popovers();
                                            s.line_media_menu = Some((
                                                LineMediaMenuTarget::ChatMessage {
                                                    msg_id: mid_r.clone(),
                                                    media_url: url_r.clone(),
                                                    is_video: is_vid,
                                                },
                                                x,
                                                y,
                                            ));
                                            cx.notify();
                                        });
                                    }
                                })
                                .on_click(move |_, _, cx| {
                                    cx.stop_propagation();
                                    match mtype.as_str() {
                                        "image" => line_actions::line_open_message_image_full(
                                            st_act.clone(),
                                            mid1.clone(),
                                            url1.clone(),
                                            cx,
                                        ),
                                        "video" => line_actions::line_play_video(
                                            st_act.clone(),
                                            mid1.clone(),
                                            url1.clone(),
                                            cx,
                                        ),
                                        _ => {}
                                    }
                                })
                                .child(preview),
                        );
                    }
                    rows_out.push(row_el.into_any_element());
                }
                rows_out
            });
            div()
                .flex_1()
                .min_h(px(0.0))
                .w_full()
                .pt(px(8.0))
                .child(vlist.size_full())
                .into_any_element()
        } else {
            // Danh sách ảo hoá 1 cột cho Tệp / Liên kết / Tất cả (mỗi dòng cao cố định 58px).
            let items_rc = Rc::new(items);
            let thumbs_rc = Rc::new(media_thumbs);
            let sel_rc = Rc::new(selected_imgs);
            let store_gal = self.store.clone();
            let kind_rc = Rc::new(kind);
            let vlist = uniform_list("line-gal-list-vlist", items_len, move |range, _window, cx| {
                let mut rows_out = Vec::with_capacity(range.len());
                for idx in range {
                    let Some(m) = items_rc.get(idx) else {
                        rows_out.push(div().h(px(58.0)).into_any_element());
                        continue;
                    };
                    let thumb = thumbs_rc.get(&m.id).cloned();
                    let is_img = m.msg_type == "image";
                    let is_vid = m.msg_type == "video";
                    let is_sel = sel_rc.contains(&m.id);
                    let st_act = store_gal.clone();
                    let st_r = store_gal.clone();
                    let mid1 = m.id.clone();
                    let mid_r = m.id.clone();
                    let url1 = m.media_url.clone();
                    let url_r = m.media_url.clone();
                    let mtype = m.msg_type.clone();
                    let is_link_row = kind_rc.as_str() == "link"
                        || (kind_rc.as_str() == "all" && extract_first_url(&m.text).is_some() && !is_img && !is_vid);
                    let link_for_click = if is_link_row {
                        extract_first_url(&m.text)
                    } else {
                        None
                    };
                    let title_text = if let Some(ref u) = link_for_click {
                        u.clone()
                    } else if !m.text.trim().is_empty() {
                        m.text.clone()
                    } else if is_vid {
                        "[Video]".to_string()
                    } else if is_img {
                        "[Hình ảnh]".to_string()
                    } else {
                        "[Tệp đính kèm]".to_string()
                    };

                    let lead_el: AnyElement = if let Some(p) = thumb.filter(|_| is_img || is_vid) {
                        div()
                            .relative()
                            .size(px(40.0))
                            .flex_shrink_0()
                            .rounded(px(7.0))
                            .overflow_hidden()
                            .child(render_line_cached_img(
                                &store_gal,
                                &p,
                                160,
                                40.0,
                                40.0,
                                ObjectFit::Cover,
                                pal,
                                cx,
                            ))
                            .when(is_vid, |el| {
                                el.child(
                                    div()
                                        .absolute()
                                        .inset_0()
                                        .bg(hexa(0x000000, 0.3))
                                        .flex()
                                        .items_center()
                                        .justify_center()
                                        .text_size(px(11.0))
                                        .text_color(hexa(0xffffff, 1.0))
                                        .child("▶"),
                                )
                            })
                            .into_any_element()
                    } else {
                        div()
                            .size(px(36.0))
                            .flex_shrink_0()
                            .rounded(px(7.0))
                            .bg(pal.surface2)
                            .flex()
                            .items_center()
                            .justify_center()
                            .child(icon(
                                if is_link_row {
                                    IconKind::ExternalLink
                                } else if is_vid {
                                    IconKind::Video
                                } else if is_img {
                                    IconKind::Image
                                } else {
                                    IconKind::Paperclip
                                },
                                15.0,
                                if is_link_row {
                                    pal.accent_fg
                                } else {
                                    pal.muted
                                },
                            ))
                            .into_any_element()
                    };

                    rows_out.push(
                        div()
                            .w_full()
                            .h(px(58.0))
                            .px(px(10.0))
                            .pb(px(6.0))
                            .child(
                                div()
                                    .id(SharedString::from(format!("line-gal-open-{idx}")))
                                    .w_full()
                                    .h(px(52.0))
                                    .px(px(9.0))
                                    .rounded(px(9.0))
                                    .bg(pal.chat_bg)
                                    .border_1()
                                    .border_color(if is_sel {
                                        pal.accent
                                    } else {
                                        pal.border
                                    })
                                    .flex()
                                    .items_center()
                                    .gap(px(8.0))
                                    .cursor_pointer()
                                    .on_mouse_down(MouseButton::Right, move |ev, _, cx| {
                                        if is_img || is_vid {
                                            cx.stop_propagation();
                                            let x = f32::from(ev.position.x) as f64;
                                            let y = f32::from(ev.position.y) as f64;
                                            st_r.update(cx, |s, cx| {
                                                s.close_popovers();
                                                s.line_media_menu = Some((
                                                    LineMediaMenuTarget::ChatMessage {
                                                        msg_id: mid_r.clone(),
                                                        media_url: url_r.clone(),
                                                        is_video: is_vid,
                                                    },
                                                    x,
                                                    y,
                                                ));
                                                cx.notify();
                                            });
                                        }
                                    })
                                    .on_click(move |_, _, cx| {
                                        cx.stop_propagation();
                                        if let Some(u) = link_for_click.as_ref() {
                                            let _ = open::that(u);
                                            return;
                                        }
                                        match mtype.as_str() {
                                            "image" => line_actions::line_open_message_image_full(
                                                st_act.clone(),
                                                mid1.clone(),
                                                url1.clone(),
                                                cx,
                                            ),
                                            "video" => line_actions::line_play_video(
                                                st_act.clone(),
                                                mid1.clone(),
                                                url1.clone(),
                                                cx,
                                            ),
                                            "voice" => line_actions::line_play_voice(
                                                st_act.clone(),
                                                mid1.clone(),
                                                url1.clone(),
                                                cx,
                                            ),
                                            _ => line_actions::line_open_or_save_file(
                                                st_act.clone(),
                                                mid1.clone(),
                                                url1.clone(),
                                                false,
                                                cx,
                                            ),
                                        }
                                    })
                                    .child(lead_el)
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
                                                    .text_color(if is_link_row {
                                                        if pal.is_dark {
                                                            hex(0x60a5fa)
                                                        } else {
                                                            hex(0x0284c7)
                                                        }
                                                    } else {
                                                        pal.text
                                                    })
                                                    .truncate()
                                                    .child(title_text),
                                            )
                                            .child(
                                                div()
                                                    .text_size(px(10.5))
                                                    .text_color(pal.muted)
                                                    .truncate()
                                                    .child(fmt_conv_time(m.ts)),
                                            ),
                                    ),
                            )
                            .into_any_element(),
                    );
                }
                rows_out
            });
            div()
                .flex_1()
                .min_h(px(0.0))
                .w_full()
                .pt(px(8.0))
                .child(vlist.size_full())
                .into_any_element()
        };

        div()
            .w(px(306.0))
            .h_full()
            .flex_shrink_0()
            .bg(pal.surface)
            .border_l_1()
            .border_color(pal.border)
            .flex()
            .flex_col()
            .child(
                div()
                    .px(px(12.0))
                    .py(px(10.0))
                    .border_b_1()
                    .border_color(pal.border)
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(
                        div()
                            .text_size(px(13.5))
                            .font_weight(FontWeight::BOLD)
                            .text_color(pal.text)
                            .child(format!("Kho Media ({items_len})")),
                    )
                    .child(
                        div()
                            .id("line-gal-close")
                            .size(px(26.0))
                            .rounded(px(7.0))
                            .flex()
                            .items_center()
                            .justify_center()
                            .cursor_pointer()
                            .hover(move |s| s.bg(pal.hover_subtle))
                            .on_click(move |_, _, cx| {
                                cx.stop_propagation();
                                line_actions::line_close_media_gallery(st_close.clone(), cx);
                            })
                            .child(icon(IconKind::Close, 14.0, pal.muted)),
                    ),
            )
            .child(tabs)
            .when(sel_count > 0, |el| {
                el.child(
                    div()
                        .px(px(10.0))
                        .pb(px(6.0))
                        .child(
                            div()
                                .id("line-gal-dl-sel")
                                .w_full()
                                .py(px(6.0))
                                .rounded(px(8.0))
                                .bg(pal.accent)
                                .flex()
                                .items_center()
                                .justify_center()
                                .text_size(px(12.0))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(pal.accent_ink)
                                .cursor_pointer()
                                .on_click(move |_, _, cx| {
                                    cx.stop_propagation();
                                    line_actions::line_download_selected_images(
                                        st_dl.clone(),
                                        cx,
                                    );
                                })
                                .child(format!("Tải {sel_count} ảnh đã chọn (.jpg)")),
                        ),
                )
            })
            .child(grid)
            .into_any_element()
    }

    fn render_group_members(
        &self,
        pal: crate::ui::theme::Palette,
        members: Vec<line_app::LineContact>,
        media_thumbs: &std::collections::HashMap<String, std::path::PathBuf>,
        my_mid: &str,
        chat_id: &str,
        chat_title: &str,
        cx: &mut App,
    ) -> AnyElement {
        let st_close = self.store.clone();
        let st_inv = self.store.clone();
        let st_ren = self.store.clone();
        let st_lv = self.store.clone();
        let cid_ren = chat_id.to_string();
        let title_ren = chat_title.to_string();
        let cid_lv = chat_id.to_string();
        let title_lv = chat_title.to_string();
        let mut list = div()
            .id("line-members-scroll")
            .flex_1()
            .overflow_y_scroll()
            .p(px(10.0))
            .flex()
            .flex_col()
            .gap(px(5.0));
        if members.is_empty() {
            list = list.child(
                div()
                    .p(px(10.0))
                    .text_size(px(12.5))
                    .text_color(pal.muted)
                    .child("Đang tải danh sách thành viên nhóm LINE…"),
            );
        } else {
            for (idx, m) in members.iter().enumerate() {
                let st_chat = self.store.clone();
                let st_kick = self.store.clone();
                let mc = m.clone();
                let is_self = !my_mid.is_empty() && m.mid == my_mid;
                let cid_k = chat_id.to_string();
                let mid_k = m.mid.clone();
                let name_k = m.name.clone();
                let av_p = media_thumbs.get(&format!("av:{}", m.mid));
                list = list.child(
                    div()
                        .id(SharedString::from(format!("line-mem-{idx}")))
                        .px(px(10.0))
                        .py(px(8.0))
                        .rounded(px(8.0))
                        .bg(pal.chat_bg)
                        .border_1()
                        .border_color(pal.border)
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap(px(7.0))
                        .cursor_pointer()
                        .hover(move |s| s.bg(pal.hover_subtle))
                        .on_click(move |_, _, cx| {
                            cx.stop_propagation();
                            line_actions::line_close_group_members(st_chat.clone(), cx);
                            line_actions::line_open_chat_with_contact(
                                st_chat.clone(),
                                mc.clone(),
                                cx,
                            );
                        })
                        .child(render_line_avatar(&self.store, av_p, &m.name, 30.0, false, pal.chat_bg, pal, cx))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .text_size(px(12.5))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(pal.text)
                                .truncate()
                                .child(if is_self {
                                    format!("{} (Bạn)", m.name)
                                } else {
                                    m.name.clone()
                                }),
                        )
                        .when(!is_self && !chat_id.is_empty(), |el| {
                            el.child(
                                div()
                                    .id(SharedString::from(format!("line-mem-kick-{idx}")))
                                    .px(px(6.0))
                                    .py(px(2.5))
                                    .rounded(px(6.0))
                                    .bg(hexa(0xEF4444, 0.14))
                                    .hover(|s| s.bg(hexa(0xEF4444, 0.26)))
                                    .text_size(px(10.5))
                                    .text_color(hex(0xEF4444))
                                    .cursor_pointer()
                                    .on_click(move |_, _, cx| {
                                        cx.stop_propagation();
                                        line_actions::line_remove_group_member(
                                            st_kick.clone(),
                                            cid_k.clone(),
                                            mid_k.clone(),
                                            name_k.clone(),
                                            cx,
                                        );
                                    })
                                    .child("Mời ra"),
                            )
                        })
                        .child(
                            div()
                                .text_size(px(11.0))
                                .text_color(pal.accent_fg)
                                .child("Nhắn →"),
                        ),
                );
            }
        }
        div()
            .w(px(306.0))
            .h_full()
            .flex_shrink_0()
            .bg(pal.surface)
            .border_l_1()
            .border_color(pal.border)
            .flex()
            .flex_col()
            .child(
                div()
                    .px(px(12.0))
                    .py(px(10.0))
                    .border_b_1()
                    .border_color(pal.border)
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(
                        div()
                            .text_size(px(13.5))
                            .font_weight(FontWeight::BOLD)
                            .text_color(pal.text)
                            .child(format!("Thành viên nhóm ({})", members.len())),
                    )
                    .child(
                        div()
                            .id("line-mem-close")
                            .size(px(26.0))
                            .rounded(px(7.0))
                            .flex()
                            .items_center()
                            .justify_center()
                            .cursor_pointer()
                            .hover(move |s| s.bg(pal.hover_subtle))
                            .on_click(move |_, _, cx| {
                                cx.stop_propagation();
                                line_actions::line_close_group_members(st_close.clone(), cx);
                            })
                            .child(icon(IconKind::Close, 14.0, pal.muted)),
                    ),
            )
            .when(!chat_id.is_empty(), |el| {
                el.child(
                    div()
                        .px(px(10.0))
                        .py(px(8.0))
                        .border_b_1()
                        .border_color(pal.border)
                        .flex()
                        .items_center()
                        .gap(px(6.0))
                        .child(
                            div()
                                .id("line-grp-act-invite")
                                .flex_1()
                                .py(px(5.0))
                                .rounded(px(7.0))
                                .bg(hexa(pal.accent_rgb, 0.16))
                                .hover(|s| s.bg(hexa(pal.accent_rgb, 0.25)))
                                .text_size(px(11.5))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(pal.accent_fg)
                                .flex()
                                .items_center()
                                .justify_center()
                                .cursor_pointer()
                                .on_click(move |_, _, cx| {
                                    cx.stop_propagation();
                                    let need_sync = st_inv.read(cx).line_contacts.is_empty();
                                    st_inv.update(cx, |s, cx| {
                                        s.line_invite_modal_open = true;
                                        cx.notify();
                                    });
                                    if need_sync {
                                        line_actions::line_sync_contacts(st_inv.clone(), cx);
                                    }
                                })
                                .child("+ Mời"),
                        )
                        .child(
                            div()
                                .id("line-grp-act-rename")
                                .flex_1()
                                .py(px(5.0))
                                .rounded(px(7.0))
                                .bg(pal.hover_subtle)
                                .hover(move |s| s.bg(pal.surface3))
                                .text_size(px(11.5))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(pal.text)
                                .flex()
                                .items_center()
                                .justify_center()
                                .cursor_pointer()
                                .on_click(move |_, _, cx| {
                                    cx.stop_propagation();
                                    st_ren.update(cx, |s, cx| {
                                        s.line_rename_group_modal =
                                            Some((cid_ren.clone(), title_ren.clone()));
                                        cx.notify();
                                    });
                                })
                                .child("Đổi tên"),
                        )
                        .child(
                            div()
                                .id("line-grp-act-leave")
                                .px(px(8.0))
                                .py(px(5.0))
                                .rounded(px(7.0))
                                .bg(hexa(0xEF4444, 0.14))
                                .hover(|s| s.bg(hexa(0xEF4444, 0.25)))
                                .text_size(px(11.5))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(hex(0xEF4444))
                                .flex()
                                .items_center()
                                .justify_center()
                                .cursor_pointer()
                                .on_click(move |_, _, cx| {
                                    cx.stop_propagation();
                                    st_lv.update(cx, |s, cx| {
                                        s.line_leave_confirm =
                                            Some((cid_lv.clone(), title_lv.clone()));
                                        cx.notify();
                                    });
                                })
                                .child("Rời nhóm"),
                        ),
                )
            })
            .child(list)
            .into_any_element()
    }

    fn render_account_modal(
        &self,
        pal: crate::ui::theme::Palette,
        accounts: Vec<line_app::LineAccountSummary>,
        pin_target: Option<(String, String, bool)>,
    ) -> AnyElement {
        let st_close = self.store.clone();
        let st_add = self.store.clone();
        let st_submit = self.store.clone();
        let st_cancel_pin = self.store.clone();
        let pin_in = self.pin_input.clone();
        let old_pin_in = self.old_pin_input.clone();

        let mut list = div().flex().flex_col().gap(px(8.0));
        for (idx, a) in accounts.iter().enumerate() {
            let st_sw = self.store.clone();
            let st_pin = self.store.clone();
            let mid1 = a.mid.clone();
            let mid2 = a.mid.clone();
            let name1 = a.name.clone();
            let name2 = a.name.clone();
            list = list.child(
                div()
                    .p(px(10.0))
                    .rounded(px(10.0))
                    .bg(if a.is_active {
                        hexa(pal.accent_rgb, 0.12)
                    } else {
                        pal.chat_bg
                    })
                    .border_1()
                    .border_color(if a.is_active {
                        hexa(pal.accent_rgb, 0.6)
                    } else {
                        pal.border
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
                                    .text_size(px(13.0))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(pal.text)
                                    .truncate()
                                    .child(a.name.clone()),
                            )
                            .child(
                                div()
                                    .text_size(px(11.0))
                                    .text_color(pal.muted)
                                    .child(if a.is_active {
                                        if a.has_pin {
                                            "Đang sử dụng · Đã khoá mã PIN 6 số"
                                        } else {
                                            "Đang sử dụng · Chưa đặt mã PIN"
                                        }
                                    } else if a.has_pin {
                                        "Đã đặt mã PIN 6 số"
                                    } else {
                                        "Chưa đặt mã PIN (sẽ đặt khi chuyển)"
                                    }),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(6.0))
                            .child(
                                div()
                                    .id(SharedString::from(format!("line-acc-pin-{idx}")))
                                    .px(px(8.0))
                                    .py(px(4.5))
                                    .rounded(px(7.0))
                                    .bg(pal.hover_subtle)
                                    .text_size(px(11.5))
                                    .text_color(pal.text)
                                    .cursor_pointer()
                                    .on_click(move |_, _, cx| {
                                        cx.stop_propagation();
                                        line_actions::line_start_pin_for_account(
                                            st_pin.clone(),
                                            mid2.clone(),
                                            name2.clone(),
                                            true,
                                            cx,
                                        );
                                    })
                                    .child(if a.has_pin { "Đổi PIN" } else { "Đặt PIN" }),
                            )
                            .when(!a.is_active, |el| {
                                el.child(
                                    div()
                                        .id(SharedString::from(format!("line-acc-sw-{idx}")))
                                        .px(px(9.0))
                                        .py(px(4.5))
                                        .rounded(px(7.0))
                                        .bg(pal.accent)
                                        .text_size(px(11.5))
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(pal.accent_ink)
                                        .cursor_pointer()
                                        .on_click(move |_, _, cx| {
                                            cx.stop_propagation();
                                            line_actions::line_start_pin_for_account(
                                                st_sw.clone(),
                                                mid1.clone(),
                                                name1.clone(),
                                                false,
                                                cx,
                                            );
                                        })
                                        .child("Chuyển TK"),
                                )
                            }),
                    ),
            );
        }

        div()
            .id("line-acc-modal-backdrop")
            .absolute()
            .inset_0()
            .bg(hexa(0x000000, 0.45))
            .flex()
            .items_center()
            .justify_center()
            .child(
                div()
                    .w(px(460.0))
                    .max_h(px(560.0))
                    .p(px(18.0))
                    .rounded(px(14.0))
                    .bg(pal.surface)
                    .border_1()
                    .border_color(pal.border)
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
                                    .text_color(pal.text)
                                    .child("Đa tài khoản LINE (Mã PIN 6 số riêng)"),
                            )
                            .child(
                                div()
                                    .id("line-acc-modal-close")
                                    .size(px(28.0))
                                    .rounded(px(7.0))
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .cursor_pointer()
                                    .hover(move |s| s.bg(pal.hover_subtle))
                                    .on_click(move |_, _, cx| {
                                        cx.stop_propagation();
                                        line_actions::line_close_account_modal(
                                            st_close.clone(),
                                            cx,
                                        );
                                    })
                                    .child(icon(IconKind::Close, 15.0, pal.muted)),
                            ),
                    )
                    .child(list)
                    .when_some(pin_target, |el, (_mid, tname, is_set)| {
                        el.child(
                            div()
                                .p(px(12.0))
                                .rounded(px(10.0))
                                .bg(pal.chat_bg)
                                .border_1()
                                .border_color(hexa(pal.accent_rgb, 0.5))
                                .flex()
                                .flex_col()
                                .gap(px(8.0))
                                .child(
                                    div()
                                        .text_size(px(12.5))
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(pal.text)
                                        .child(if is_set {
                                            format!("Đặt / Đổi mã PIN 6 số cho: {tname}")
                                        } else {
                                            format!("Nhập mã PIN 6 số để chuyển sang: {tname}")
                                        }),
                                )
                                .when(is_set, |el2| el2.child(Input::new(&self.old_pin_input)))
                                .child(Input::new(&self.pin_input))
                                .child(
                                    div()
                                        .flex()
                                        .items_center()
                                        .justify_end()
                                        .gap(px(8.0))
                                        .child(
                                            div()
                                                .id("line-acc-pin-cancel")
                                                .px(px(10.0))
                                                .py(px(5.0))
                                                .rounded(px(7.0))
                                                .bg(pal.hover_subtle)
                                                .text_size(px(12.0))
                                                .text_color(pal.muted)
                                                .cursor_pointer()
                                                .on_click(move |_, _, cx| {
                                                    cx.stop_propagation();
                                                    st_cancel_pin.update(cx, |s, cx| {
                                                        s.line_account_pin_target = None;
                                                        cx.notify();
                                                    });
                                                })
                                                .child("Huỷ"),
                                        )
                                        .child(
                                            div()
                                                .id("line-acc-pin-ok")
                                                .px(px(12.0))
                                                .py(px(5.0))
                                                .rounded(px(7.0))
                                                .bg(pal.accent)
                                                .text_size(px(12.0))
                                                .font_weight(FontWeight::SEMIBOLD)
                                                .text_color(pal.accent_ink)
                                                .cursor_pointer()
                                                .on_click(move |_, window, cx| {
                                                    cx.stop_propagation();
                                                    let p = pin_in.read(cx).value().to_string();
                                                    let op =
                                                        old_pin_in.read(cx).value().to_string();
                                                    pin_in.update(cx, |i, cx| {
                                                        i.set_value(String::new(), window, cx)
                                                    });
                                                    old_pin_in.update(cx, |i, cx| {
                                                        i.set_value(String::new(), window, cx)
                                                    });
                                                    line_actions::line_submit_account_pin(
                                                        st_submit.clone(),
                                                        p,
                                                        op,
                                                        cx,
                                                    );
                                                })
                                                .child("Xác nhận"),
                                        ),
                                ),
                        )
                    })
                    .child(
                        div()
                            .id("line-acc-add-new")
                            .w_full()
                            .py(px(9.0))
                            .rounded(px(9.0))
                            .bg(hexa(pal.accent_rgb, 0.14))
                            .border_1()
                            .border_color(hexa(pal.accent_rgb, 0.45))
                            .flex()
                            .items_center()
                            .justify_center()
                            .text_size(px(12.5))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(pal.accent_fg)
                            .cursor_pointer()
                            .on_click(move |_, _, cx| {
                                cx.stop_propagation();
                                line_actions::line_add_new_account(st_add.clone(), cx);
                            })
                            .child("+ Thêm tài khoản LINE mới (Quét QR độc lập)"),
                    )
                    .child({
                        let st_lo = self.store.clone();
                        div()
                            .id("line-acc-logout-cur")
                            .w_full()
                            .py(px(8.0))
                            .rounded(px(9.0))
                            .bg(hexa(0xef4444, 0.10))
                            .border_1()
                            .border_color(hexa(0xef4444, 0.30))
                            .flex()
                            .items_center()
                            .justify_center()
                            .gap(px(6.0))
                            .text_size(px(12.0))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(gpui::rgb(0xef4444))
                            .cursor_pointer()
                            .on_click(move |_, _, cx| {
                                cx.stop_propagation();
                                st_lo.update(cx, |s, _| s.line_account_modal_open = false);
                                line_actions::line_logout(st_lo.clone(), cx);
                            })
                            .child(icon(IconKind::Logout, 14.0, gpui::rgb(0xef4444).into()))
                            .child("Đăng xuất tài khoản LINE hiện tại")
                    }),
            )
            .into_any_element()
    }
}

struct LineViewSnapshot {
    pal: crate::ui::theme::Palette,
    logged_in: bool,
    profile: Option<line_app::LineProfile>,
    status_msg: String,
    qr_b64: Option<String>,
    qr_pin: String,
    qr_busy: bool,
    convs: Vec<line_app::LineConversation>,
    active_chat: Option<String>,
    msgs: Vec<line_app::LineMessage>,
    album_open: bool,
    album_loading: bool,
    album_all_mode: bool,
    albums: Vec<line_app::LineAlbum>,
    active_album: Option<line_app::LineAlbum>,
    album_photos: Vec<line_app::LineAlbumPhoto>,
    album_thumbs: std::collections::HashMap<String, std::path::PathBuf>,
    album_failed: std::collections::HashMap<String, String>,
    album_downloading: bool,
    has_e2ee_keys: bool,
    media_thumbs: std::collections::HashMap<String, std::path::PathBuf>,
    media_failed: std::collections::HashMap<String, String>,
    video_loading: std::collections::HashSet<String>,
    selected_imgs: std::collections::HashSet<String>,
    reply_to: Option<line_app::LineMessage>,
    forward_msg: Option<line_app::LineMessage>,
    search_q: String,
    search_hits: Vec<line_app::LineMessage>,
    loading_older: bool,
    left_tab: u8,
    contacts: Vec<line_app::LineContact>,
    media_gallery_open: bool,
    media_gallery_kind: String,
    media_gallery_items: Vec<line_app::LineMessage>,
    members_open: bool,
    group_members: Vec<line_app::LineContact>,
    group_members_len: usize,
    album_creating: bool,
    accounts: Vec<line_app::LineAccountSummary>,
    account_modal_open: bool,
    account_pin_target: Option<(String, String, bool)>,
    call_link: Option<String>,
    rail_tab: u8,
    chat_filter: u8,
    notifs: Vec<LineNotifItem>,
    recalled_msgs: Vec<line_app::LineMessage>,
    trashed_msgs: Vec<line_app::LineMessage>,
    recalled_count: i64,
    trash_count: i64,
    trash_sub_tab: u8,
    chat_search_open: bool,
    chat_search_q: String,
    chat_search_idx: usize,
    chat_sort_mode: u8,
    unread_divider_count: usize,
    emoji_open: bool,
    attach_menu_open: bool,
    capture_menu_open: bool,
    new_chat_open: bool,
    hovered_msg_id: Option<String>,
    select_img_mode: bool,
    scroll_seq: u64,
    recent_stickers: Vec<line_app::LineStickerItem>,
    sticker_thumbs: std::collections::HashMap<String, std::path::PathBuf>,
    leave_confirm: Option<(String, String)>,
    rename_group_modal: Option<(String, String)>,
    invite_modal_open: bool,
    rename_album_modal: Option<(String, String, String)>,
    delete_album_confirm: Option<(String, String, String)>,
    pending_attachments: Vec<crate::app::types::PendingAttachment>,
}

impl Render for LineWorkspaceView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let draft_has_at = self.draft_input.read(cx).value().contains('@');
        let snap = {
            let s = self.store.read(cx);
            let logged_in = s.line_logged_in;
            let need_albums = logged_in && s.line_album_open;
            let need_contacts = logged_in
                && (s.line_rail_tab == 1 || s.line_new_chat_open || s.line_invite_modal_open);
            let need_gallery = logged_in && s.line_media_gallery_open;
            let need_group_members =
                logged_in && (s.line_members_open || s.line_invite_modal_open || draft_has_at);
            let need_accounts = logged_in && s.line_account_modal_open;
            let need_notifs = logged_in && s.line_rail_tab == 2;
            let need_recalled = logged_in && s.line_rail_tab == 4 && s.line_trash_sub_tab == 0;
            let need_trashed = logged_in && s.line_rail_tab == 4 && s.line_trash_sub_tab != 0;
            let need_stickers = logged_in && s.line_emoji_open;
            let need_search_hits = logged_in && !s.line_search_q.trim().is_empty();
            LineViewSnapshot {
                pal: palette(&s.shell_settings.theme),
                logged_in,
                profile: s.line_profile.clone(),
                status_msg: s.line_status_msg.clone(),
                qr_b64: s.line_qr_png_b64.clone(),
                qr_pin: s.line_qr_pin.clone(),
                qr_busy: s.line_qr_busy,
                convs: if logged_in { s.line_conversations.clone() } else { Vec::new() },
                active_chat: s.line_active_chat.clone(),
                msgs: if logged_in { s.line_messages.clone() } else { Vec::new() },
                album_open: s.line_album_open,
                album_loading: s.line_album_loading,
                album_all_mode: s.line_album_all_mode,
                albums: if need_albums { s.line_albums.clone() } else { Vec::new() },
                active_album: s.line_active_album.clone(),
                album_photos: if need_albums { s.line_album_photos.clone() } else { Vec::new() },
                album_thumbs: if need_albums {
                    s.line_album_thumbs.clone()
                } else {
                    std::collections::HashMap::new()
                },
                album_failed: if need_albums {
                    s.line_album_failed.clone()
                } else {
                    std::collections::HashMap::new()
                },
                album_downloading: s.line_album_downloading,
                has_e2ee_keys: s.line_has_e2ee_keys,
                media_thumbs: if logged_in {
                    s.line_media_thumbs.clone()
                } else {
                    std::collections::HashMap::new()
                },
                media_failed: if logged_in {
                    s.line_media_failed.clone()
                } else {
                    std::collections::HashMap::new()
                },
                video_loading: if logged_in {
                    s.line_video_loading.clone()
                } else {
                    std::collections::HashSet::new()
                },
                selected_imgs: if logged_in && s.line_select_img_mode {
                    s.line_selected_imgs.clone()
                } else {
                    std::collections::HashSet::new()
                },
                reply_to: s.line_reply_to.clone(),
                forward_msg: s.line_forward_msg.clone(),
                search_q: s.line_search_q.clone(),
                search_hits: if need_search_hits { s.line_search_hits.clone() } else { Vec::new() },
                loading_older: s.line_loading_older,
                left_tab: s.line_left_tab,
                contacts: if need_contacts { s.line_contacts.clone() } else { Vec::new() },
                media_gallery_open: s.line_media_gallery_open,
                media_gallery_kind: s.line_media_gallery_kind.clone(),
                media_gallery_items: if need_gallery {
                    s.line_media_gallery_items.clone()
                } else {
                    Vec::new()
                },
                members_open: s.line_members_open,
                group_members: if need_group_members {
                    s.line_group_members.clone()
                } else {
                    Vec::new()
                },
                group_members_len: s.line_group_members.len(),
                album_creating: s.line_album_creating,
                accounts: if need_accounts { s.line_accounts.clone() } else { Vec::new() },
                account_modal_open: s.line_account_modal_open,
                account_pin_target: s.line_account_pin_target.clone(),
                call_link: s.line_call_link.clone(),
                rail_tab: s.line_rail_tab,
                chat_filter: s.line_chat_filter,
                notifs: if need_notifs { s.line_notifs.clone() } else { Vec::new() },
                recalled_msgs: if need_recalled { s.line_recalled_msgs.clone() } else { Vec::new() },
                trashed_msgs: if need_trashed { s.line_trashed_msgs.clone() } else { Vec::new() },
                recalled_count: s.line_recalled_count,
                trash_count: s.line_trash_count,
                trash_sub_tab: s.line_trash_sub_tab,
                chat_search_open: s.line_chat_search_open,
                chat_search_q: s.line_chat_search_q.clone(),
                chat_search_idx: s.line_chat_search_idx,
                chat_sort_mode: s.line_chat_sort_mode,
                unread_divider_count: s.line_unread_divider_count,
                emoji_open: s.line_emoji_open,
                attach_menu_open: s.line_attach_menu_open,
                capture_menu_open: s.line_capture_menu_open,
                new_chat_open: s.line_new_chat_open,
                hovered_msg_id: s.line_hovered_msg_id.clone(),
                select_img_mode: s.line_select_img_mode,
                scroll_seq: s.line_scroll_seq,
                recent_stickers: if need_stickers {
                    s.line_recent_stickers.clone()
                } else {
                    Vec::new()
                },
                sticker_thumbs: if need_stickers {
                    s.line_sticker_thumbs.clone()
                } else {
                    std::collections::HashMap::new()
                },
                leave_confirm: s.line_leave_confirm.clone(),
                rename_group_modal: s.line_rename_group_modal.clone(),
                invite_modal_open: s.line_invite_modal_open,
                rename_album_modal: s.line_rename_album_modal.clone(),
                delete_album_confirm: s.line_delete_album_confirm.clone(),
                pending_attachments: if logged_in {
                    s.line_pending_attachments.clone()
                } else {
                    Vec::new()
                },
            }
        };
        let LineViewSnapshot {
            pal,
            logged_in,
            profile,
            status_msg,
            qr_b64,
            qr_pin,
            qr_busy,
            convs,
            active_chat,
            msgs,
            album_open,
            album_loading,
            album_all_mode,
            albums,
            active_album,
            album_photos,
            album_thumbs,
            album_failed,
            album_downloading,
            has_e2ee_keys,
            media_thumbs,
            media_failed,
            video_loading,
            selected_imgs,
            reply_to,
            forward_msg,
            search_q,
            search_hits,
            loading_older,
            left_tab: _,
            contacts,
            media_gallery_open,
            media_gallery_kind,
            media_gallery_items,
            members_open,
            group_members,
            group_members_len,
            album_creating,
            accounts,
            account_modal_open,
            account_pin_target,
            call_link,
            rail_tab,
            chat_filter,
            notifs,
            recalled_msgs,
            trashed_msgs,
            recalled_count,
            trash_count,
            trash_sub_tab,
            chat_search_open,
            chat_search_q,
            chat_search_idx,
            chat_sort_mode,
            unread_divider_count,
            emoji_open,
            attach_menu_open,
            capture_menu_open,
            new_chat_open,
            hovered_msg_id,
            select_img_mode,
            scroll_seq,
            recent_stickers,
            sticker_thumbs,
            leave_confirm,
            rename_group_modal,
            invite_modal_open,
            rename_album_modal,
            delete_album_confirm,
            pending_attachments,
        } = snap;

        // Tự nạp tên cũ vào `group_name_input` khi mở modal đổi tên nhóm hoặc đổi tên Album
        let active_rename_prefill = rename_group_modal
            .as_ref()
            .map(|(cid, name)| (format!("grp:{cid}"), name.clone()))
            .or_else(|| {
                rename_album_modal
                    .as_ref()
                    .map(|(_, aid, ttl)| (format!("alb:{aid}"), ttl.clone()))
            });
        if let Some((rk, val)) = active_rename_prefill {
            if self.loaded_rename_key.as_deref() != Some(rk.as_str()) {
                self.loaded_rename_key = Some(rk);
                self.group_name_input
                    .update(cx, |i, cx| i.set_value(val, window, cx));
            }
        } else if self.loaded_rename_key.is_some() {
            self.loaded_rename_key = None;
        }

        if !logged_in {
            return self.render_login_screen(status_msg, qr_b64, qr_pin, qr_busy, pal);
        }

        let my_mid = profile
            .as_ref()
            .map(|p| p.mid.clone())
            .unwrap_or_default();
        let _ = profile;
        let st_refresh = self.store.clone();
        let st_albums_all = self.store.clone();
        let st_resync_e2ee = self.store.clone();
        let st_sync_ct = self.store.clone();

        // --- Cột trái: Đồng bộ 3 nút Rail (0 = Tin nhắn, 1 = Danh bạ, 2 = Thông báo) ---
        let mut conv_list = div()
            .id("line-conv-scroll")
            .flex_1()
            .overflow_y_scroll()
            .flex()
            .flex_col()
            .p(px(6.0))
            .gap(px(3.0));

        let q_lower = search_q.trim().to_lowercase();
        if rail_tab == 1 {
            // Tab Danh bạ LINE (Nhóm tham gia + Bạn bè)
            let groups: Vec<&line_app::LineConversation> = convs
                .iter()
                .filter(|c| {
                    c.is_group && (q_lower.is_empty() || c.name.to_lowercase().contains(&q_lower))
                })
                .collect();
            if !groups.is_empty() {
                conv_list = conv_list.child(
                    div()
                        .px(px(8.0))
                        .pt(px(4.0))
                        .pb(px(2.0))
                        .text_size(px(11.5))
                        .font_weight(FontWeight::BOLD)
                        .text_color(pal.muted)
                        .child(format!("Nhóm tham gia ({})", groups.len())),
                );
                for (gidx, g) in groups.iter().enumerate() {
                    let st_g = self.store.clone();
                    let gid = g.id.clone();
                    let g_av = media_thumbs.get(&format!("av:{}", g.id));
                    conv_list = conv_list.child(
                        div()
                            .id(SharedString::from(format!("line-ct-grp-{gidx}")))
                            .w_full()
                            .px(px(10.0))
                            .py(px(7.0))
                            .rounded(px(9.0))
                            .flex()
                            .items_center()
                            .gap(px(10.0))
                            .cursor_pointer()
                            .hover(move |s| s.bg(pal.hover_subtle))
                            .on_click(move |_, _, cx| {
                                cx.stop_propagation();
                                line_actions::line_set_rail_tab(st_g.clone(), 0, cx);
                                line_actions::line_select_chat(st_g.clone(), gid.clone(), cx);
                            })
                            .child(render_line_avatar(&self.store, g_av, &g.name, 34.0, true, pal.surface, pal, cx))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .text_size(px(13.0))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(pal.text)
                                    .truncate()
                                    .child(g.name.clone()),
                            ),
                    );
                }
            }
            conv_list = conv_list.child(
                div()
                    .px(px(8.0))
                    .pt(px(8.0))
                    .pb(px(3.0))
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(
                        div()
                            .text_size(px(11.5))
                            .font_weight(FontWeight::BOLD)
                            .text_color(pal.muted)
                            .child(format!("Bạn bè LINE ({})", contacts.len())),
                    )
                    .child(
                        div()
                            .id("line-ct-sync-btn")
                            .text_size(px(11.5))
                            .text_color(pal.accent_fg)
                            .cursor_pointer()
                            .on_click(move |_, _, cx| {
                                cx.stop_propagation();
                                line_actions::line_sync_contacts(st_sync_ct.clone(), cx);
                            })
                            .child("Đồng bộ"),
                    ),
            );
            let filtered_ct: Vec<&line_app::LineContact> = contacts
                .iter()
                .filter(|c| q_lower.is_empty() || c.name.to_lowercase().contains(&q_lower))
                .collect();
            if filtered_ct.is_empty() {
                conv_list = conv_list.child(
                    div()
                        .p(px(16.0))
                        .text_size(px(12.5))
                        .text_color(pal.muted)
                        .child("Chưa có bạn bè nào. Bấm Đồng bộ để tải danh bạ LINE."),
                );
            } else {
                for (idx, ct) in filtered_ct.iter().enumerate() {
                    let st_open = self.store.clone();
                    let ct_owned = (*ct).clone();
                    let ct_av = media_thumbs.get(&format!("av:{}", ct.mid));
                    conv_list = conv_list.child(
                        div()
                            .id(SharedString::from(format!("line-ct-{idx}")))
                            .w_full()
                            .px(px(10.0))
                            .py(px(8.0))
                            .rounded(px(9.0))
                            .flex()
                            .items_center()
                            .gap(px(10.0))
                            .cursor_pointer()
                            .hover(move |s| s.bg(pal.hover_subtle))
                            .on_click(move |_, _, cx| {
                                cx.stop_propagation();
                                line_actions::line_open_chat_with_contact(
                                    st_open.clone(),
                                    ct_owned.clone(),
                                    cx,
                                );
                            })
                            .child(render_line_avatar(&self.store, ct_av, &ct.name, 34.0, false, pal.surface, pal, cx))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .text_size(px(13.0))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(pal.text)
                                    .truncate()
                                    .child(ct.name.clone()),
                            ),
                    );
                }
            }
        } else if rail_tab == 2 {
            // Tab Thông báo LINE (gắn trực tiếp với nút Chuông trên thanh Rail)
            conv_list = conv_list.child(
                div()
                    .px(px(8.0))
                    .py(px(4.0))
                    .text_size(px(11.5))
                    .font_weight(FontWeight::BOLD)
                    .text_color(pal.muted)
                    .child(format!("Thông báo LINE ({})", notifs.len())),
            );
            if notifs.is_empty() {
                conv_list = conv_list.child(
                    div()
                        .p(px(18.0))
                        .text_size(px(12.5))
                        .text_color(pal.muted)
                        .child("Chưa có thông báo mới nào từ LINE. Tin nhắn chưa đọc và cuộc gọi đến/nhỡ sẽ hiện tại đây."),
                );
            } else {
                for (nidx, nf) in notifs.iter().enumerate() {
                    let st_n = self.store.clone();
                    let ncid = nf.chat_id.clone();
                    conv_list = conv_list.child(
                        div()
                            .id(SharedString::from(format!("line-notif-{nidx}")))
                            .w_full()
                            .px(px(10.0))
                            .py(px(9.0))
                            .rounded(px(9.0))
                            .bg(if nf.is_call {
                                pal.accent_soft
                            } else {
                                pal.chat_bg
                            })
                            .border_1()
                            .border_color(pal.border)
                            .flex()
                            .flex_col()
                            .gap(px(3.0))
                            .cursor_pointer()
                            .hover(move |s| s.bg(pal.hover_subtle))
                            .on_click(move |_, _, cx| {
                                cx.stop_propagation();
                                line_actions::line_set_rail_tab(st_n.clone(), 0, cx);
                                line_actions::line_select_chat(st_n.clone(), ncid.clone(), cx);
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
                                            .text_color(if nf.is_call {
                                                pal.accent_fg
                                            } else {
                                                pal.text
                                            })
                                            .truncate()
                                            .child(if nf.is_call {
                                                format!("📞 {}", nf.title)
                                            } else {
                                                nf.title.clone()
                                            }),
                                    )
                                    .child(
                                        div()
                                            .text_size(px(10.5))
                                            .text_color(pal.muted)
                                            .child(fmt_conv_time(nf.ts)),
                                    ),
                            )
                            .child(
                                div()
                                    .text_size(px(11.5))
                                    .text_color(pal.muted)
                                    .truncate()
                                    .child(nf.body.clone()),
                            ),
                    );
                }
            }
        } else if rail_tab == 4 {
            // Tab 4: Tin nhắn thu hồi & Thùng rác LINE (đồng bộ hoàn toàn với nút trên thanh Rail Zalo)
            let st_sub0 = self.store.clone();
            let st_sub1 = self.store.clone();
            let st_clr_trash = self.store.clone();
            let st_ref_rec = self.store.clone();

            conv_list = conv_list.child(
                div()
                    .w_full()
                    .px(px(6.0))
                    .pb(px(6.0))
                    .flex()
                    .flex_col()
                    .gap(px(6.0))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap(px(6.0))
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(px(6.0))
                                    .child(icon(
                                        if trash_sub_tab == 0 {
                                            IconKind::History
                                        } else {
                                            IconKind::Trash
                                        },
                                        15.0,
                                        pal.accent_fg,
                                    ))
                                    .child(
                                        div()
                                            .text_size(px(12.5))
                                            .font_weight(FontWeight::BOLD)
                                            .text_color(pal.text)
                                            .child(format!(
                                                "{} thu hồi · {} rác",
                                                recalled_count, trash_count
                                            )),
                                    ),
                            )
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(px(4.0))
                                    .when(trash_sub_tab == 1 && trash_count > 0, |el| {
                                        el.child(
                                            div()
                                                .id("line-trash-clear-all")
                                                .px(px(7.0))
                                                .py(px(3.0))
                                                .rounded(px(6.0))
                                                .bg(hexa(0xef4444, 0.14))
                                                .text_size(px(10.5))
                                                .font_weight(FontWeight::SEMIBOLD)
                                                .text_color(gpui::rgb(0xef4444))
                                                .cursor_pointer()
                                                .on_click(move |_, _, cx| {
                                                    cx.stop_propagation();
                                                    line_actions::line_clear_trash_local(
                                                        st_clr_trash.clone(),
                                                        cx,
                                                    );
                                                })
                                                .child("Dọn rác"),
                                        )
                                    })
                                    .child(
                                        div()
                                            .id("line-rec-refresh")
                                            .px(px(6.0))
                                            .py(px(3.0))
                                            .rounded(px(6.0))
                                            .bg(pal.hover_subtle)
                                            .text_size(px(10.5))
                                            .text_color(pal.muted)
                                            .cursor_pointer()
                                            .on_click(move |_, _, cx| {
                                                cx.stop_propagation();
                                                line_actions::line_refresh_recalled_and_trash(
                                                    st_ref_rec.clone(),
                                                    cx,
                                                );
                                            })
                                            .child("Làm mới"),
                                    ),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(4.0))
                            .child(
                                div()
                                    .id("line-trash-sub-0")
                                    .flex_1()
                                    .py(px(5.0))
                                    .rounded(px(7.0))
                                    .bg(if trash_sub_tab == 0 {
                                        hexa(pal.accent_rgb, 0.16)
                                    } else {
                                        pal.chat_bg
                                    })
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .text_size(px(11.5))
                                    .font_weight(if trash_sub_tab == 0 {
                                        FontWeight::SEMIBOLD
                                    } else {
                                        FontWeight::NORMAL
                                    })
                                    .text_color(if trash_sub_tab == 0 {
                                        pal.accent_fg
                                    } else {
                                        pal.muted
                                    })
                                    .cursor_pointer()
                                    .on_click(move |_, _, cx| {
                                        cx.stop_propagation();
                                        line_actions::line_set_trash_sub_tab(st_sub0.clone(), 0, cx);
                                    })
                                    .child(format!("Tin thu hồi ({recalled_count})")),
                            )
                            .child(
                                div()
                                    .id("line-trash-sub-1")
                                    .flex_1()
                                    .py(px(5.0))
                                    .rounded(px(7.0))
                                    .bg(if trash_sub_tab == 1 {
                                        hexa(pal.accent_rgb, 0.16)
                                    } else {
                                        pal.chat_bg
                                    })
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .text_size(px(11.5))
                                    .font_weight(if trash_sub_tab == 1 {
                                        FontWeight::SEMIBOLD
                                    } else {
                                        FontWeight::NORMAL
                                    })
                                    .text_color(if trash_sub_tab == 1 {
                                        pal.accent_fg
                                    } else {
                                        pal.muted
                                    })
                                    .cursor_pointer()
                                    .on_click(move |_, _, cx| {
                                        cx.stop_propagation();
                                        line_actions::line_set_trash_sub_tab(st_sub1.clone(), 1, cx);
                                    })
                                    .child(format!("Thùng rác ({trash_count})")),
                            ),
                    ),
            );

            let src_list = if trash_sub_tab == 0 {
                &recalled_msgs
            } else {
                &trashed_msgs
            };
            let q_fold = fold_vi_ascii_line(&q_lower);
            let filtered_items: Vec<&line_app::LineMessage> = src_list
                .iter()
                .filter(|m| {
                    if q_fold.is_empty() {
                        return true;
                    }
                    let cname = convs
                        .iter()
                        .find(|c| c.id == m.chat_id)
                        .map(|c| c.name.as_str())
                        .unwrap_or("");
                    fold_vi_ascii_line(cname).contains(&q_fold)
                        || fold_vi_ascii_line(&m.sender_name).contains(&q_fold)
                        || fold_vi_ascii_line(&m.orig_text).contains(&q_fold)
                        || fold_vi_ascii_line(&m.text).contains(&q_fold)
                })
                .collect();

            if filtered_items.is_empty() {
                conv_list = conv_list.child(
                    div()
                        .p(px(18.0))
                        .text_size(px(12.5))
                        .text_color(pal.muted)
                        .child(if trash_sub_tab == 0 {
                            "Chưa có tin nhắn LINE nào bị thu hồi được ghi nhận."
                        } else {
                            "Thùng rác LINE đang trống."
                        }),
                );
            } else {
                for (ridx, rm) in filtered_items.iter().enumerate() {
                    let conv_opt = convs.iter().find(|c| c.id == rm.chat_id);
                    let cname = conv_opt
                        .map(|c| c.name.clone())
                        .unwrap_or_else(|| rm.chat_id.clone());
                    let is_grp = conv_opt.map(|c| c.is_group).unwrap_or(false);
                    let av_p = media_thumbs.get(&format!("av:{}", rm.chat_id));
                    let preview_txt = if !rm.orig_text.trim().is_empty() {
                        rm.orig_text.clone()
                    } else if !rm.orig_msg_type.trim().is_empty() && rm.orig_msg_type != "text" {
                        match rm.orig_msg_type.as_str() {
                            "image" => "[Hình ảnh đã thu hồi]".to_string(),
                            "video" => "[Video đã thu hồi]".to_string(),
                            "voice" => "[Tin nhắn thoại đã thu hồi]".to_string(),
                            "file" => "[Tệp đính kèm đã thu hồi]".to_string(),
                            _ => rm.text.clone(),
                        }
                    } else {
                        rm.text.clone()
                    };
                    let sender_lbl = if rm.mine {
                        "Bạn".to_string()
                    } else if !rm.sender_name.trim().is_empty() {
                        rm.sender_name.clone()
                    } else {
                        cname.clone()
                    };

                    let st_jump = self.store.clone();
                    let cid_jump = rm.chat_id.clone();
                    let st_rest = self.store.clone();
                    let mid_rest = rm.id.clone();
                    let st_purge = self.store.clone();
                    let mid_purge = rm.id.clone();

                    conv_list = conv_list.child(
                        div()
                            .id(SharedString::from(format!("line-rec-item-{ridx}")))
                            .w_full()
                            .px(px(10.0))
                            .py(px(8.0))
                            .rounded(px(9.0))
                            .bg(pal.chat_bg)
                            .border_1()
                            .border_color(pal.border)
                            .flex()
                            .flex_col()
                            .gap(px(5.0))
                            .cursor_pointer()
                            .hover(move |s| s.bg(pal.hover_subtle))
                            .on_click(move |_, _, cx| {
                                cx.stop_propagation();
                                line_actions::line_set_rail_tab(st_jump.clone(), 0, cx);
                                line_actions::line_select_chat(
                                    st_jump.clone(),
                                    cid_jump.clone(),
                                    cx,
                                );
                            })
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(px(8.0))
                                    .child(render_line_avatar(
                                        &self.store,
                                        av_p,
                                        &cname,
                                        30.0,
                                        is_grp,
                                        pal.chat_bg,
                                        pal,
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
                                                    .justify_between()
                                                    .gap(px(4.0))
                                                    .child(
                                                        div()
                                                            .flex_1()
                                                            .min_w_0()
                                                            .text_size(px(12.5))
                                                            .font_weight(FontWeight::SEMIBOLD)
                                                            .text_color(pal.text)
                                                            .truncate()
                                                            .child(cname),
                                                    )
                                                    .child(
                                                        div()
                                                            .text_size(px(10.5))
                                                            .text_color(pal.muted)
                                                            .child(fmt_conv_time(rm.ts)),
                                                    ),
                                            )
                                            .child(
                                                div()
                                                    .text_size(px(11.0))
                                                    .text_color(pal.muted)
                                                    .truncate()
                                                    .child(format!("{sender_lbl}:")),
                                            ),
                                    ),
                            )
                            .child(
                                div()
                                    .px(px(8.0))
                                    .py(px(5.0))
                                    .rounded(px(7.0))
                                    .bg(pal.surface)
                                    .text_size(px(12.0))
                                    .text_color(pal.text)
                                    .child(preview_txt),
                            )
                            .when(trash_sub_tab == 1, |el| {
                                el.child(
                                    div()
                                        .flex()
                                        .items_center()
                                        .justify_end()
                                        .gap(px(6.0))
                                        .child(
                                            div()
                                                .id(SharedString::from(format!(
                                                    "line-trash-restore-{ridx}"
                                                )))
                                                .px(px(8.0))
                                                .py(px(3.5))
                                                .rounded(px(6.0))
                                                .bg(hexa(pal.accent_rgb, 0.16))
                                                .text_size(px(11.0))
                                                .font_weight(FontWeight::SEMIBOLD)
                                                .text_color(pal.accent_fg)
                                                .cursor_pointer()
                                                .on_click(move |_, _, cx| {
                                                    cx.stop_propagation();
                                                    line_actions::line_restore_message_local(
                                                        st_rest.clone(),
                                                        mid_rest.clone(),
                                                        cx,
                                                    );
                                                })
                                                .child("Khôi phục"),
                                        )
                                        .child(
                                            div()
                                                .id(SharedString::from(format!(
                                                    "line-trash-purge-{ridx}"
                                                )))
                                                .px(px(8.0))
                                                .py(px(3.5))
                                                .rounded(px(6.0))
                                                .bg(hexa(0xef4444, 0.14))
                                                .text_size(px(11.0))
                                                .font_weight(FontWeight::SEMIBOLD)
                                                .text_color(gpui::rgb(0xef4444))
                                                .cursor_pointer()
                                                .on_click(move |_, _, cx| {
                                                    cx.stop_propagation();
                                                    line_actions::line_purge_message_local(
                                                        st_purge.clone(),
                                                        mid_purge.clone(),
                                                        cx,
                                                    );
                                                })
                                                .child("Xoá hẳn"),
                                        ),
                                )
                            }),
                    );
                }
            }
        } else {
            let mut filtered_convs: Vec<&line_app::LineConversation> = convs
                .iter()
                .filter(|c| {
                    let pass_folder = match chat_filter {
                        1 => c.unread > 0,
                        2 => !c.is_group,
                        3 => c.is_group,
                        _ => true,
                    };
                    let pass_q = q_lower.is_empty()
                        || c.name.to_lowercase().contains(&q_lower)
                        || c.last_text.to_lowercase().contains(&q_lower);
                    pass_folder && pass_q
                })
                .collect();

            if chat_sort_mode == 1 {
                filtered_convs.sort_by(|a, b| {
                    b.pinned
                        .cmp(&a.pinned)
                        .then_with(|| (b.unread > 0).cmp(&(a.unread > 0)))
                        .then_with(|| b.last_ts.cmp(&a.last_ts))
                });
            }

            // Hiển thị lối mở nhanh Keep Memo ở đầu danh sách (chuẩn LINE PC Ảnh 1) nếu chưa nằm trong danh sách
            let has_keep_in_list = !my_mid.is_empty() && filtered_convs.iter().any(|c| c.id == my_mid);
            if chat_filter == 0 && q_lower.is_empty() && !my_mid.is_empty() && !has_keep_in_list {
                let st_km_row = self.store.clone();
                let is_km_active = active_chat.as_deref() == Some(my_mid.as_str());
                conv_list = conv_list.child(
                    div()
                        .id("line-conv-keep-memo-shortcut")
                        .w_full()
                        .px(px(10.0))
                        .py(px(9.0))
                        .rounded(px(10.0))
                        .bg(if is_km_active {
                            hexa(pal.accent_rgb, 0.14)
                        } else {
                            gpui::transparent_black()
                        })
                        .flex()
                        .items_center()
                        .gap(px(10.0))
                        .cursor_pointer()
                        .hover(move |s| s.bg(pal.hover_subtle))
                        .on_click(move |_, _, cx| {
                            cx.stop_propagation();
                            line_actions::line_open_keep_memo(st_km_row.clone(), cx);
                        })
                        .child(
                            div()
                                .size(px(38.0))
                                .rounded_full()
                                .bg(pal.accent)
                                .flex_shrink_0()
                                .flex()
                                .items_center()
                                .justify_center()
                                .child(icon(IconKind::Cloud, 18.0, pal.accent_ink)),
                        )
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .flex()
                                .flex_col()
                                .gap(px(2.0))
                                .child(
                                    div()
                                        .text_size(px(13.0))
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(pal.text)
                                        .child("Keep Memo"),
                                )
                                .child(
                                    div()
                                        .text_size(px(11.5))
                                        .text_color(pal.muted)
                                        .truncate()
                                        .child("Ghi chú cá nhân, ảnh, video và liên kết"),
                                ),
                        ),
                );
            }

            if filtered_convs.is_empty() && search_hits.is_empty() {
                conv_list = conv_list.child(
                    div()
                        .p(px(18.0))
                        .text_size(px(12.5))
                        .text_color(pal.muted)
                        .child(if q_lower.is_empty() {
                            "Không có hội thoại LINE nào trong mục này."
                        } else {
                            "Không tìm thấy hội thoại hoặc tin nhắn nào khớp."
                        }),
                );
            } else {
                for (idx, c) in filtered_convs.iter().enumerate() {
                    let is_active = active_chat.as_deref() == Some(c.id.as_str());
                    let is_keep_memo = !my_mid.is_empty() && c.id == my_mid;
                    let st_sel = self.store.clone();
                    let st_rc = self.store.clone();
                    let cid = c.id.clone();
                    let cid_rc = c.id.clone();
                    let av_path = media_thumbs.get(&format!("av:{}", c.id));
                    let av_el = if is_keep_memo {
                        div()
                            .size(px(38.0))
                            .rounded_full()
                            .bg(pal.accent)
                            .flex_shrink_0()
                            .flex()
                            .items_center()
                            .justify_center()
                            .child(icon(IconKind::Cloud, 18.0, pal.accent_ink))
                            .into_any_element()
                    } else {
                        render_line_avatar(
                            &self.store,
                            av_path,
                            &c.name,
                            38.0,
                            c.is_group,
                            pal.surface,
                            pal,
                            cx,
                        )
                    };
                    let base_name = if is_keep_memo {
                        "Keep Memo".to_string()
                    } else if c.is_group && c.member_count > 0 {
                        format!("{} ({})", c.name, c.member_count)
                    } else {
                        c.name.clone()
                    };
                    let mut display_name = base_name;
                    if c.pinned {
                        display_name = format!("📌 {display_name}");
                    }
                    if c.muted {
                        display_name = format!("{display_name} 🔇");
                    }
                    let conv_time = fmt_conv_time(c.last_ts);
                    conv_list = conv_list.child(
                        div()
                            .id(SharedString::from(format!("line-conv-{idx}")))
                            .w_full()
                            .px(px(10.0))
                            .py(px(9.0))
                            .rounded(px(10.0))
                            .bg(if is_active {
                                hexa(pal.accent_rgb, 0.14)
                            } else {
                                gpui::transparent_black()
                            })
                            .flex()
                            .items_center()
                            .gap(px(10.0))
                            .cursor_pointer()
                            .hover(move |s| s.bg(pal.hover_subtle))
                            .on_mouse_down(MouseButton::Right, move |ev, _, cx| {
                                cx.stop_propagation();
                                let x = f32::from(ev.position.x) as f64;
                                let y = f32::from(ev.position.y) as f64;
                                st_rc.update(cx, |s, cx| {
                                    s.close_popovers();
                                    s.line_conv_menu = Some((cid_rc.clone(), x, y));
                                    cx.notify();
                                });
                            })
                            .on_click(move |_, _, cx| {
                                cx.stop_propagation();
                                line_actions::line_select_chat(st_sel.clone(), cid.clone(), cx);
                            })
                            .child(div().flex_shrink_0().child(av_el))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .overflow_hidden()
                                    .flex()
                                    .flex_col()
                                    .gap(px(2.0))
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
                                                    .text_size(px(13.0))
                                                    .font_weight(FontWeight::SEMIBOLD)
                                                    .text_color(pal.text)
                                                    .truncate()
                                                    .child(crate::ui::common::single_line_text(&display_name)),
                                            )
                                            .when(!conv_time.is_empty(), |el| {
                                                el.child(
                                                    div()
                                                        .flex_shrink_0()
                                                        .whitespace_nowrap()
                                                        .text_size(px(10.5))
                                                        .text_color(pal.muted)
                                                        .child(conv_time),
                                                )
                                            }),
                                    )
                                    .child(
                                        div()
                                            .w_full()
                                            .min_w_0()
                                            .overflow_hidden()
                                            .whitespace_nowrap()
                                            .text_size(px(11.5))
                                            .text_color(pal.muted)
                                            .truncate()
                                            .child(if c.last_text.is_empty() {
                                                "Nhấn để xem tin nhắn".to_string()
                                            } else {
                                                crate::ui::common::single_line_text(&c.last_text)
                                            }),
                                    ),
                            )
                            .when(c.unread > 0, |el| {
                                el.child(
                                    div()
                                        .px(px(6.0))
                                        .py(px(1.5))
                                        .rounded_full()
                                        .bg(pal.accent)
                                        .text_size(px(10.5))
                                        .font_weight(FontWeight::BOLD)
                                        .text_color(pal.accent_ink)
                                        .child(format!("{}", c.unread.min(99))),
                                )
                            }),
                    );
                }

                // Kết quả tìm kiếm tin nhắn trong line.db
                if !q_lower.is_empty() && !search_hits.is_empty() {
                    conv_list = conv_list.child(
                        div()
                            .px(px(8.0))
                            .pt(px(8.0))
                            .pb(px(3.0))
                            .text_size(px(11.0))
                            .font_weight(FontWeight::BOLD)
                            .text_color(pal.muted)
                            .child(format!("Tin nhắn khớp ({})", search_hits.len())),
                    );
                    for (hidx, hm) in search_hits.iter().take(25).enumerate() {
                        let st_jump = self.store.clone();
                        let hcid = hm.chat_id.clone();
                        let cname = convs
                            .iter()
                            .find(|c| c.id == hm.chat_id)
                            .map(|c| c.name.clone())
                            .unwrap_or_else(|| "Hội thoại LINE".to_string());
                        conv_list = conv_list.child(
                            div()
                                .id(SharedString::from(format!("line-hit-{hidx}")))
                                .px(px(10.0))
                                .py(px(7.0))
                                .rounded(px(8.0))
                                .bg(pal.chat_bg)
                                .flex()
                                .flex_col()
                                .gap(px(2.0))
                                .cursor_pointer()
                                .hover(move |s| s.bg(pal.hover_subtle))
                                .on_click(move |_, _, cx| {
                                    cx.stop_propagation();
                                    line_actions::line_select_chat(
                                        st_jump.clone(),
                                        hcid.clone(),
                                        cx,
                                    );
                                })
                                .child(
                                    div()
                                        .text_size(px(11.5))
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(pal.accent_fg)
                                        .truncate()
                                        .child(cname),
                                )
                                .child(
                                    div()
                                        .text_size(px(11.5))
                                        .text_color(pal.text)
                                        .truncate()
                                        .child(hm.text.clone()),
                                ),
                        );
                    }
                }
            }
        }

        // Cột trái tối giản chuẩn LINE PC (không trùng lặp nút Đăng xuất hay tiêu đề thừa với thanh Rail)
        let has_unread_groups = convs.iter().any(|c| c.is_group && c.unread > 0);
        let has_unread_any = convs.iter().any(|c| c.unread > 0);
        let st_sort = self.store.clone();
        let st_new_chat_fab = self.store.clone();

        let left_pane = div()
            .relative()
            .w(px(296.0))
            .h_full()
            .flex_shrink_0()
            .bg(pal.surface)
            .border_r_1()
            .border_color(pal.border)
            .flex()
            .flex_col()
            .child(
                // Hàng 1 chuẩn LINE PC: Tab thư mục (Tất cả · Bạn bè · Nhóm · Chưa đọc) + 2 icon nhỏ (Album tổng & Làm mới)
                div()
                    .px(px(10.0))
                    .pt(px(10.0))
                    .pb(px(6.0))
                    .border_b_1()
                    .border_color(pal.border)
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(4.0))
                    .child(if rail_tab == 0 {
                        let mut folder_bar = div().flex().items_center().gap(px(2.0)).flex_1().min_w_0();
                        for (fid, lbl, dot) in [
                            (0u8, "Tất cả", false),
                            (2u8, "Bạn bè", false),
                            (3u8, "Nhóm", has_unread_groups),
                            (1u8, "Chưa đọc", has_unread_any),
                        ] {
                            let st_f = self.store.clone();
                            let active = chat_filter == fid;
                            folder_bar = folder_bar.child(
                                div()
                                    .id(SharedString::from(format!("line-folder-{fid}")))
                                    .relative()
                                    .px(px(6.5))
                                    .py(px(5.0))
                                    .rounded(px(7.0))
                                    .bg(if active {
                                        hexa(pal.accent_rgb, 0.14)
                                    } else {
                                        gpui::transparent_black()
                                    })
                                    .text_size(px(11.5))
                                    .font_weight(if active {
                                        FontWeight::BOLD
                                    } else {
                                        FontWeight::MEDIUM
                                    })
                                    .text_color(if active {
                                        pal.accent_fg
                                    } else {
                                        pal.muted
                                    })
                                    .cursor_pointer()
                                    .hover(move |s| s.bg(pal.hover_subtle))
                                    .on_click(move |_, _, cx| {
                                        cx.stop_propagation();
                                        line_actions::line_set_chat_filter(st_f.clone(), fid, cx);
                                    })
                                    .child(lbl)
                                    .when(dot && !active, |el| {
                                        el.child(
                                            div()
                                                .absolute()
                                                .top(px(3.0))
                                                .right(px(2.0))
                                                .size(px(5.0))
                                                .rounded_full()
                                                .bg(pal.accent),
                                        )
                                    }),
                            );
                        }
                        folder_bar.into_any_element()
                    } else {
                        let title_tab = match rail_tab {
                            1 => "Danh bạ LINE",
                            2 => "Thông báo LINE",
                            4 => "Thu hồi & Thùng rác",
                            _ => "LINE",
                        };
                        div()
                            .flex_1()
                            .min_w_0()
                            .px(px(4.0))
                            .text_size(px(13.5))
                            .font_weight(FontWeight::BOLD)
                            .text_color(pal.text)
                            .truncate()
                            .child(title_tab)
                            .into_any_element()
                    })
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(2.0))
                            .flex_shrink_0()
                            .child(
                                div()
                                    .id("line-albums-all-btn")
                                    .size(px(26.0))
                                    .rounded(px(7.0))
                                    .bg(if album_open {
                                        hexa(pal.accent_rgb, 0.16)
                                    } else {
                                        gpui::transparent_black()
                                    })
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .cursor_pointer()
                                    .hover(move |s| s.bg(pal.hover_subtle))
                                    .tooltip(|window, cx| Tooltip::new("Tất cả Album ảnh LINE").build(window, cx))
                                    .on_click(move |_, _, cx| {
                                        cx.stop_propagation();
                                        line_actions::line_open_albums(
                                            st_albums_all.clone(),
                                            true,
                                            cx,
                                        );
                                    })
                                    .child(icon(
                                        IconKind::Image,
                                        14.5,
                                        if album_open {
                                            pal.accent_fg
                                        } else {
                                            pal.muted
                                        },
                                    )),
                            )
                            .child(
                                div()
                                    .id("line-refresh-btn")
                                    .size(px(26.0))
                                    .rounded(px(7.0))
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .cursor_pointer()
                                    .hover(move |s| s.bg(pal.hover_subtle))
                                    .tooltip(|window, cx| Tooltip::new("Đồng bộ lại hội thoại LINE").build(window, cx))
                                    .on_click(move |_, _, cx| {
                                        cx.stop_propagation();
                                        line_actions::line_sync_conversations(
                                            st_refresh.clone(),
                                            cx,
                                        );
                                    })
                                    .child(icon(IconKind::Refresh, 14.5, pal.muted)),
                            ),
                    ),
            )
            .when(!has_e2ee_keys, |el| {
                el.child(
                    div()
                        .mx(px(8.0))
                        .mt(px(8.0))
                        .p(px(9.0))
                        .rounded(px(9.0))
                        .bg(hexa(0xF59E0B, 0.14))
                        .border_1()
                        .border_color(hexa(0xF59E0B, 0.45))
                        .flex()
                        .flex_col()
                        .gap(px(6.0))
                        .child(
                            div()
                                .text_size(px(11.5))
                                .text_color(pal.text)
                                .child("Chưa có khoá giải mã E2EE (quét lại QR 1 lần để đọc & gửi tin nhắn mã hoá)."),
                        )
                        .child(
                            div()
                                .id("line-btn-resync-e2ee")
                                .px(px(9.0))
                                .py(px(4.5))
                                .rounded(px(7.0))
                                .bg(pal.accent)
                                .text_size(px(11.5))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(pal.accent_ink)
                                .cursor_pointer()
                                .hover(|s| s.opacity(0.9))
                                .on_click(move |_, _, cx| {
                                    cx.stop_propagation();
                                    line_actions::line_resync_e2ee_qr(st_resync_e2ee.clone(), cx);
                                })
                                .child("Đồng bộ khoá E2EE (Quét QR)"),
                        ),
                )
            })
            .child(
                // Hàng 2 chuẩn LINE PC: Ô tìm kiếm + nút sắp xếp ↑↓ (Mới nhất / Chưa đọc lên đầu)
                div()
                    .px(px(8.0))
                    .pt(px(8.0))
                    .pb(px(5.0))
                    .flex()
                    .items_center()
                    .gap(px(5.0))
                    .child(div().flex_1().min_w_0().child(Input::new(&self.search_input)))
                    .when(rail_tab == 0, |el| {
                        el.child(
                            div()
                                .id("line-sort-btn")
                                .size(px(30.0))
                                .rounded(px(8.0))
                                .bg(if chat_sort_mode == 1 {
                                    hexa(pal.accent_rgb, 0.16)
                                } else {
                                    gpui::transparent_black()
                                })
                                .flex_shrink_0()
                                .flex()
                                .items_center()
                                .justify_center()
                                .text_size(px(12.5))
                                .font_weight(FontWeight::BOLD)
                                .text_color(if chat_sort_mode == 1 {
                                    pal.accent_fg
                                } else {
                                    pal.muted
                                })
                                .cursor_pointer()
                                .hover(move |s| s.bg(pal.hover_subtle))
                                .tooltip(move |window, cx| {
                                    Tooltip::new(if chat_sort_mode == 1 {
                                        "Đang xếp tin chưa đọc lên đầu (bấm đổi về mới nhất)"
                                    } else {
                                        "Sắp xếp danh sách (bấm đưa chưa đọc lên đầu)"
                                    })
                                    .build(window, cx)
                                })
                                .on_click(move |_, _, cx| {
                                    cx.stop_propagation();
                                    line_actions::line_toggle_chat_sort(st_sort.clone(), cx);
                                })
                                .child("⇅"),
                        )
                    }),
            )
            .child(conv_list)
            .when(rail_tab == 0, |el| {
                // Nút tròn xanh lá nổi góc dưới-phải cột trái chuẩn Ảnh 1 LINE PC: Nhắn tin mới
                el.child(
                    div()
                        .id("line-new-chat-fab")
                        .absolute()
                        .right(px(14.0))
                        .bottom(px(14.0))
                        .size(px(42.0))
                        .rounded_full()
                        .bg(pal.accent)
                        .shadow_lg()
                        .flex()
                        .items_center()
                        .justify_center()
                        .cursor_pointer()
                        .hover(|s| s.opacity(0.92))
                        .tooltip(|window, cx| Tooltip::new("Bắt đầu trò chuyện mới").build(window, cx))
                        .on_click(move |_, _, cx| {
                            cx.stop_propagation();
                            st_new_chat_fab.update(cx, |s, cx| {
                                s.close_popovers();
                                s.line_new_chat_open = true;
                                cx.notify();
                            });
                        })
                        .child(icon(IconKind::Plus, 20.0, hex(0xffffff))),
                )
            });

        // --- Cột phải: Khung chat LINE (+ Ngăn trượt phải cho Kho Media / Thành viên) ---
        let active_conv = active_chat
            .as_ref()
            .and_then(|cid| convs.iter().find(|c| &c.id == cid).cloned());
        let active_title = active_conv
            .as_ref()
            .map(|c| c.name.clone())
            .unwrap_or_default();

        let active_conv_for_drawer = active_chat
            .as_ref()
            .and_then(|cid| convs.iter().find(|c| &c.id == cid));
        let right_drawer: Option<AnyElement> = if members_open {
            let cid = active_chat.as_deref().unwrap_or("");
            let ctitle = active_conv_for_drawer
                .map(|c| c.name.as_str())
                .unwrap_or("");
            Some(self.render_group_members(
                pal,
                group_members.clone(),
                &media_thumbs,
                &my_mid,
                cid,
                ctitle,
                cx,
            ))
        } else if media_gallery_open {
            Some(self.render_media_gallery(
                pal,
                media_gallery_kind,
                media_gallery_items,
                media_thumbs.clone(),
                selected_imgs.clone(),
                cx,
            ))
        } else {
            None
        };

        let right_pane: AnyElement = if album_open {
            let st_close_alb = self.store.clone();
            let st_tab_chat = self.store.clone();
            let st_tab_all = self.store.clone();
            let st_back = self.store.clone();
            let st_dl_all = self.store.clone();
            let st_add_alb_photo = self.store.clone();
            let st_create_alb = self.store.clone();
            let alb_title_ref = self.album_title_input.clone();

            let header_bar = if let Some(ref alb) = active_album {
                div()
                    .px(px(14.0))
                    .py(px(10.0))
                    .bg(pal.surface)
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
                                    .id("line-alb-back-btn")
                                    .px(px(8.0))
                                    .py(px(4.5))
                                    .rounded(px(7.0))
                                    .bg(pal.hover_subtle)
                                    .cursor_pointer()
                                    .flex()
                                    .items_center()
                                    .gap(px(4.0))
                                    .text_size(px(12.0))
                                    .text_color(pal.text)
                                    .on_click(move |_, _, cx| {
                                        cx.stop_propagation();
                                        line_actions::line_back_to_album_list(
                                            st_back.clone(),
                                            cx,
                                        );
                                    })
                                    .child(icon(IconKind::ChevronLeft, 14.0, pal.text))
                                    .child("Danh sách Album"),
                            )
                            .child(
                                div()
                                    .text_size(px(14.0))
                                    .font_weight(FontWeight::BOLD)
                                    .text_color(pal.text)
                                    .child(format!(
                                        "{} ({} ảnh)",
                                        alb.title,
                                        album_photos.len().max(alb.photo_count)
                                    )),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(6.0))
                            .child({
                                let st_ren_alb = self.store.clone();
                                let a_cid = alb.chat_id.clone();
                                let a_id = alb.album_id.clone();
                                let a_ttl = alb.title.clone();
                                div()
                                    .id("line-alb-rename-btn")
                                    .px(px(9.0))
                                    .py(px(5.5))
                                    .rounded(px(8.0))
                                    .bg(pal.hover_subtle)
                                    .hover(move |s| s.bg(pal.surface3))
                                    .text_size(px(12.0))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(pal.text)
                                    .cursor_pointer()
                                    .on_click(move |_, _, cx| {
                                        cx.stop_propagation();
                                        st_ren_alb.update(cx, |s, cx| {
                                            s.line_rename_album_modal = Some((
                                                a_cid.clone(),
                                                a_id.clone(),
                                                a_ttl.clone(),
                                            ));
                                            cx.notify();
                                        });
                                    })
                                    .child("Đổi tên")
                            })
                            .child({
                                let st_del_alb = self.store.clone();
                                let a_cid = alb.chat_id.clone();
                                let a_id = alb.album_id.clone();
                                let a_ttl = alb.title.clone();
                                div()
                                    .id("line-alb-delete-btn")
                                    .px(px(9.0))
                                    .py(px(5.5))
                                    .rounded(px(8.0))
                                    .bg(hexa(0xEF4444, 0.14))
                                    .hover(|s| s.bg(hexa(0xEF4444, 0.25)))
                                    .text_size(px(12.0))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(hex(0xEF4444))
                                    .cursor_pointer()
                                    .on_click(move |_, _, cx| {
                                        cx.stop_propagation();
                                        st_del_alb.update(cx, |s, cx| {
                                            s.line_delete_album_confirm = Some((
                                                a_cid.clone(),
                                                a_id.clone(),
                                                a_ttl.clone(),
                                            ));
                                            cx.notify();
                                        });
                                    })
                                    .child("Xoá Album")
                            })
                            .child(
                                div()
                                    .id("line-alb-add-photo-btn")
                                    .px(px(10.0))
                                    .py(px(5.5))
                                    .rounded(px(8.0))
                                    .bg(hexa(pal.accent_rgb, 0.16))
                                    .text_size(px(12.0))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(pal.accent_fg)
                                    .cursor_pointer()
                                    .on_click(move |_, _, cx| {
                                        cx.stop_propagation();
                                        line_actions::line_pick_and_upload_album_photo(
                                            st_add_alb_photo.clone(),
                                            cx,
                                        );
                                    })
                                    .child("+ Thêm ảnh"),
                            )
                            .child(
                                div()
                                    .id("line-alb-dl-all-btn")
                                    .px(px(11.0))
                                    .py(px(5.5))
                                    .rounded(px(8.0))
                                    .bg(pal.accent)
                                    .text_size(px(12.0))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(pal.accent_ink)
                                    .cursor_pointer()
                                    .flex()
                                    .items_center()
                                    .gap(px(5.0))
                                    .hover(|s| s.opacity(0.9))
                                    .on_click(move |_, _, cx| {
                                        cx.stop_propagation();
                                        line_actions::line_download_album_all(
                                            st_dl_all.clone(),
                                            cx,
                                        );
                                    })
                                    .child(icon(IconKind::Download, 13.5, hexa(0xffffff, 1.0)))
                                    .child(if album_downloading {
                                        "Đang tải…"
                                    } else {
                                        "Tải cả Album (.jpg)"
                                    }),
                            )
                            .child(
                                div()
                                    .id("line-alb-close-btn")
                                    .size(px(28.0))
                                    .rounded(px(7.0))
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .cursor_pointer()
                                    .hover(move |s| s.bg(pal.hover_subtle))
                                    .on_click(move |_, _, cx| {
                                        cx.stop_propagation();
                                        line_actions::line_close_albums(st_close_alb.clone(), cx);
                                    })
                                    .child(icon(IconKind::Close, 15.0, pal.muted)),
                            ),
                    )
            } else {
                div()
                    .px(px(14.0))
                    .py(px(10.0))
                    .bg(pal.surface)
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
                                    .text_size(px(14.5))
                                    .font_weight(FontWeight::BOLD)
                                    .text_color(pal.text)
                                    .child(format!("Album ảnh LINE ({})", albums.len())),
                            )
                            .when(active_chat.is_some(), |el| {
                                el.child(
                                    div()
                                        .id("line-alb-tab-chat")
                                        .px(px(9.0))
                                        .py(px(4.0))
                                        .rounded(px(7.0))
                                        .bg(if !album_all_mode {
                                            hexa(pal.accent_rgb, 0.16)
                                        } else {
                                            gpui::transparent_black()
                                        })
                                        .text_size(px(12.0))
                                        .text_color(if !album_all_mode {
                                            pal.accent_fg
                                        } else {
                                            pal.muted
                                        })
                                        .cursor_pointer()
                                        .on_click(move |_, _, cx| {
                                            cx.stop_propagation();
                                            line_actions::line_open_albums(
                                                st_tab_chat.clone(),
                                                false,
                                                cx,
                                            );
                                        })
                                        .child("Phòng đang mở"),
                                )
                            })
                            .child(
                                div()
                                    .id("line-alb-tab-all")
                                    .px(px(9.0))
                                    .py(px(4.0))
                                    .rounded(px(7.0))
                                    .bg(if album_all_mode {
                                        hexa(pal.accent_rgb, 0.16)
                                    } else {
                                        gpui::transparent_black()
                                    })
                                    .text_size(px(12.0))
                                    .text_color(if album_all_mode {
                                        pal.accent_fg
                                    } else {
                                        pal.muted
                                    })
                                    .cursor_pointer()
                                    .on_click(move |_, _, cx| {
                                        cx.stop_propagation();
                                        line_actions::line_open_albums(st_tab_all.clone(), true, cx);
                                    })
                                    .child("Tất cả Album"),
                            ),
                    )
                    .child(
                        div()
                            .id("line-alb-close-root")
                            .size(px(28.0))
                            .rounded(px(7.0))
                            .flex()
                            .items_center()
                            .justify_center()
                            .cursor_pointer()
                            .hover(move |s| s.bg(pal.hover_subtle))
                            .on_click(move |_, _, cx| {
                                cx.stop_propagation();
                                line_actions::line_close_albums(st_close_alb.clone(), cx);
                            })
                            .child(icon(IconKind::Close, 15.0, pal.muted)),
                    )
            };

            let body_scroll: AnyElement = if !album_loading
                && active_album.is_some()
                && !album_photos.is_empty()
            {
                // Lưới ảnh Album ảo hoá theo hàng (`uniform_list`) + `width_hint = 160` vào pool thumbnail nhỏ.
                let vp_w = f32::from(window.viewport_size().width);
                let avail_w = (vp_w - 64.0 - 300.0 - 32.0).max(340.0);
                let cols = ((avail_w / 168.0).floor() as usize).clamp(2, 8);
                let row_count = album_photos.len().div_ceil(cols);
                let photos_rc = Rc::new(album_photos);
                let thumbs_rc = Rc::new(album_thumbs);
                let failed_rc = Rc::new(album_failed);
                let store_alb = self.store.clone();
                let vlist = uniform_list("line-alb-photos-vlist", row_count, move |range, _window, cx| {
                    let mut rows_out = Vec::with_capacity(range.len());
                    for r in range {
                        let mut row_el = div()
                            .w_full()
                            .h(px(168.0))
                            .pb(px(12.0))
                            .flex()
                            .items_start()
                            .gap(px(12.0));
                        for col in 0..cols {
                            let idx = r * cols + col;
                            let Some(p) = photos_rc.get(idx) else {
                                continue;
                            };
                            let st_open_lb = store_alb.clone();
                            let st_pv = store_alb.clone();
                            let st_rc_alb = store_alb.clone();
                            let p_rc = p.clone();
                            let p_vid = p.clone();
                            let p_oid = p.oid.clone();
                            let thumb_opt = thumbs_rc.get(&p.oid).cloned();

                            let preview_el: AnyElement = if p.is_video {
                                div()
                                    .id(SharedString::from(format!("line-alb-vid-{idx}")))
                                    .size(px(156.0))
                                    .rounded(px(10.0))
                                    .bg(hexa(0x0F172A, 0.85))
                                    .flex()
                                    .flex_col()
                                    .items_center()
                                    .justify_center()
                                    .gap(px(6.0))
                                    .cursor_pointer()
                                    .on_click(move |_, _, cx| {
                                        cx.stop_propagation();
                                        line_actions::line_play_album_video(
                                            st_pv.clone(),
                                            p_vid.clone(),
                                            cx,
                                        );
                                    })
                                    .child(
                                        div()
                                            .size(px(40.0))
                                            .rounded_full()
                                            .bg(hexa(0x000000, 0.6))
                                            .flex()
                                            .items_center()
                                            .justify_center()
                                            .text_size(px(16.0))
                                            .text_color(hexa(0xffffff, 1.0))
                                            .child("▶"),
                                    )
                                    .child(
                                        div()
                                            .text_size(px(11.0))
                                            .text_color(hexa(0xCBD5E1, 1.0))
                                            .child("Video Album"),
                                    )
                                    .into_any_element()
                            } else if let Some(path) = thumb_opt {
                                div()
                                    .id(SharedString::from(format!("line-alb-img-open-{idx}")))
                                    .size(px(156.0))
                                    .rounded(px(10.0))
                                    .overflow_hidden()
                                    .cursor_pointer()
                                    .on_click(move |_, _, cx| {
                                        cx.stop_propagation();
                                        line_actions::line_open_album_photo_lightbox(
                                            st_open_lb.clone(),
                                            p_oid.clone(),
                                            cx,
                                        );
                                    })
                                    .child(render_line_cached_img(
                                        &store_alb,
                                        &path,
                                        160,
                                        156.0,
                                        156.0,
                                        ObjectFit::Cover,
                                        pal,
                                        cx,
                                    ))
                                    .into_any_element()
                            } else if let Some(err_msg) = failed_rc.get(&p.oid).cloned() {
                                let st_retry_alb = store_alb.clone();
                                let p_retry = p.clone();
                                div()
                                    .id(SharedString::from(format!("line-alb-retry-{idx}")))
                                    .size(px(156.0))
                                    .p(px(10.0))
                                    .rounded(px(10.0))
                                    .bg(pal.hover_subtle)
                                    .flex()
                                    .flex_col()
                                    .items_center()
                                    .justify_center()
                                    .gap(px(4.0))
                                    .cursor_pointer()
                                    .on_click(move |_, _, cx| {
                                        cx.stop_propagation();
                                        line_actions::line_retry_album_photo(
                                            st_retry_alb.clone(),
                                            p_retry.clone(),
                                            cx,
                                        );
                                    })
                                    .child(
                                        div()
                                            .text_size(px(11.0))
                                            .text_color(pal.muted)
                                            .text_center()
                                            .child(err_msg),
                                    )
                                    .into_any_element()
                            } else {
                                div()
                                    .size(px(156.0))
                                    .rounded(px(10.0))
                                    .bg(pal.hover_subtle)
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .text_size(px(11.5))
                                    .text_color(pal.muted)
                                    .child("Đang tải ảnh…")
                                    .into_any_element()
                            };

                            row_el = row_el.child(
                                div()
                                    .id(SharedString::from(format!("line-alb-card-item-{idx}")))
                                    .rounded(px(10.0))
                                    .overflow_hidden()
                                    .border_1()
                                    .border_color(pal.border)
                                    .on_mouse_down(MouseButton::Right, move |ev, _, cx| {
                                        cx.stop_propagation();
                                        let x = f32::from(ev.position.x) as f64;
                                        let y = f32::from(ev.position.y) as f64;
                                        st_rc_alb.update(cx, |s, cx| {
                                            s.close_popovers();
                                            s.line_media_menu = Some((
                                                LineMediaMenuTarget::AlbumPhoto {
                                                    photo: p_rc.clone(),
                                                },
                                                x,
                                                y,
                                            ));
                                            cx.notify();
                                        });
                                    })
                                    .child(preview_el),
                            );
                        }
                        rows_out.push(row_el.into_any_element());
                    }
                    rows_out
                });
                div()
                    .flex_1()
                    .min_h(px(0.0))
                    .w_full()
                    .px(px(16.0))
                    .pt(px(14.0))
                    .child(vlist.size_full())
                    .into_any_element()
            } else {
                let mut body_scroll = div()
                    .id("line-alb-body-scroll")
                    .flex_1()
                    .overflow_y_scroll()
                    .p(px(16.0))
                    .flex()
                    .flex_wrap()
                    .content_start()
                    .gap(px(12.0));

                if album_loading {
                    body_scroll = body_scroll.child(
                        div()
                            .text_size(px(13.0))
                            .text_color(pal.muted)
                            .child("Đang tải dữ liệu Album ảnh từ máy chủ LINE…"),
                    );
                } else if active_album.is_some() {
                    body_scroll = body_scroll.child(
                        div()
                            .text_size(px(13.0))
                            .text_color(pal.muted)
                            .child("Album này chưa có ảnh nào."),
                    );
                } else if albums.is_empty() {
                    body_scroll = body_scroll.child(
                        div()
                            .text_size(px(13.0))
                            .text_color(pal.muted)
                            .child("Không có Album ảnh nào trong phạm vi đã chọn."),
                    );
                } else {
                    for (idx, a) in albums.iter().enumerate() {
                        let st_open = self.store.clone();
                        let a_open = a.clone();
                        let chat_label = convs
                            .iter()
                            .find(|c| c.id == a.chat_id)
                            .map(|c| c.name.clone())
                            .unwrap_or_else(|| "Nhóm / Chat LINE".to_string());
                        body_scroll = body_scroll.child(
                            div()
                                .id(SharedString::from(format!("line-alb-card-{idx}")))
                                .w(px(210.0))
                                .p(px(12.0))
                                .rounded(px(12.0))
                                .bg(pal.surface)
                                .border_1()
                                .border_color(pal.border)
                                .flex()
                                .flex_col()
                                .gap(px(6.0))
                                .cursor_pointer()
                                .hover(move |s| s.border_color(hexa(pal.accent_rgb, 0.8)))
                                .on_click(move |_, _, cx| {
                                    cx.stop_propagation();
                                    line_actions::line_select_album(st_open.clone(), a_open.clone(), cx);
                                })
                                .child(
                                    div()
                                        .flex()
                                        .items_center()
                                        .justify_between()
                                        .child(icon(IconKind::Image, 18.0, pal.accent_fg))
                                        .child(
                                            div()
                                                .px(px(7.0))
                                                .py(px(2.0))
                                                .rounded_full()
                                                .bg(hexa(pal.accent_rgb, 0.14))
                                                .text_size(px(11.0))
                                                .font_weight(FontWeight::BOLD)
                                                .text_color(pal.accent_fg)
                                                .child(format!("{} ảnh", a.photo_count)),
                                        ),
                                )
                                .child(
                                    div()
                                        .text_size(px(13.5))
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(pal.text)
                                        .truncate()
                                        .child(a.title.clone()),
                                )
                                .child(
                                    div()
                                        .text_size(px(11.5))
                                        .text_color(pal.muted)
                                        .truncate()
                                        .child(chat_label),
                                ),
                        );
                    }
                }
                body_scroll.into_any_element()
            };

            div()
                .flex_1()
                .h_full()
                .bg(pal.chat_bg)
                .flex()
                .flex_col()
                .child(header_bar)
                .when(active_album.is_none() && active_chat.is_some(), |el| {
                    el.child(
                        div()
                            .px(px(14.0))
                            .py(px(8.0))
                            .bg(pal.surface)
                            .border_b_1()
                            .border_color(pal.border)
                            .flex()
                            .items_center()
                            .gap(px(8.0))
                            .child(div().flex_1().child(Input::new(&self.album_title_input)))
                            .child(
                                div()
                                    .id("line-alb-create-btn")
                                    .px(px(12.0))
                                    .py(px(6.0))
                                    .rounded(px(8.0))
                                    .bg(pal.accent)
                                    .text_size(px(12.0))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(pal.accent_ink)
                                    .cursor_pointer()
                                    .on_click(move |_, window, cx| {
                                        cx.stop_propagation();
                                        let t = alb_title_ref.read(cx).value().to_string();
                                        if !t.trim().is_empty() {
                                            alb_title_ref.update(cx, |i, cx| {
                                                i.set_value(String::new(), window, cx)
                                            });
                                            line_actions::line_create_album(
                                                st_create_alb.clone(),
                                                t,
                                                cx,
                                            );
                                        }
                                    })
                                    .child(if album_creating {
                                        "Đang tạo…"
                                    } else {
                                        "+ Tạo Album mới"
                                    }),
                            ),
                    )
                })
                .child(body_scroll)
                .into_any_element()
        } else if active_chat.is_none() {
            div()
                .flex_1()
                .h_full()
                .bg(pal.chat_bg)
                .flex()
                .flex_col()
                .items_center()
                .justify_center()
                .gap(px(8.0))
                .child(icon(IconKind::Chat, 34.0, pal.muted))
                .child(
                    div()
                        .text_size(px(14.0))
                        .text_color(pal.muted)
                        .child("Chọn một hội thoại LINE bên trái để bắt đầu nhắn tin"),
                )
                .into_any_element()
        } else {
            let st_older = self.store.clone();
            let is_group_chat = active_conv.as_ref().map(|c| c.is_group).unwrap_or(false);

            // Tính vị trí dải phân cách "Tin nhắn chưa đọc bên dưới" (chuẩn Ảnh 2 LINE PC)
            let unread_divider_idx: Option<usize> =
                if unread_divider_count > 0 && unread_divider_count < msgs.len() {
                    Some(msgs.len().saturating_sub(unread_divider_count))
                } else {
                    None
                };

            // Tìm kiếm tin nhắn ngay bên trong phòng chat đang mở (nút 🔍 trên Header)
            let chat_q_fold = fold_vi_ascii_line(chat_search_q.trim());
            let chat_search_hits: Vec<usize> = if chat_search_open && !chat_q_fold.is_empty() {
                msgs.iter()
                    .enumerate()
                    .filter(|(_, m)| {
                        !m.unsent
                            && (fold_vi_ascii_line(&m.text).contains(&chat_q_fold)
                                || fold_vi_ascii_line(&m.sender_name).contains(&chat_q_fold))
                    })
                    .map(|(i, _)| i)
                    .collect()
            } else {
                Vec::new()
            };
            let focused_search_msg_idx: Option<usize> = if !chat_search_hits.is_empty() {
                let rev_idx = chat_search_idx.min(chat_search_hits.len() - 1);
                Some(chat_search_hits[chat_search_hits.len() - 1 - rev_idx])
            } else {
                None
            };

            // Xây danh sách dòng siêu nhẹ cho `gpui::list(ListState)` ảo hoá (không giới hạn 220 tin,
            // chỉ dựng đúng ~8–15 dòng đang nằm trong viewport màn hình giống khung chat Zalo).
            let mut rows: Vec<LineChatRow> = Vec::with_capacity(msgs.len() + 16);
            rows.push(LineChatRow::TopPad);
            rows.push(LineChatRow::LoadOlder);

            let mut prev_day = (0i32, 0u8, 0u8);
            let mut prev_sender = String::new();
            let mut prev_ts = 0i64;
            let mut focused_search_row_ix: Option<usize> = None;

            for (i, m) in msgs.iter().enumerate() {
                if unread_divider_idx == Some(i) {
                    rows.push(LineChatRow::UnreadDivider);
                }
                let cur_day = fmt_day_key(m.ts);
                let day_changed = cur_day != (0, 0, 0) && cur_day != prev_day;
                if day_changed {
                    prev_day = cur_day;
                    let day_lbl = fmt_day_label(m.ts);
                    if !day_lbl.is_empty() {
                        rows.push(LineChatRow::DaySep(day_lbl));
                    }
                }
                let same_cluster = !day_changed
                    && !prev_sender.is_empty()
                    && prev_sender == m.sender_id
                    && (m.ts - prev_ts).abs() <= 180_000;
                prev_sender = m.sender_id.clone();
                prev_ts = m.ts;
                if focused_search_msg_idx == Some(i) {
                    focused_search_row_ix = Some(rows.len());
                }
                rows.push(LineChatRow::Message {
                    idx: i,
                    same_cluster,
                });
            }
            rows.push(LineChatRow::BottomPad);

            // Đồng bộ `ListState` theo đổi phòng / tải thêm tin cũ / có tin mới / cuộn xuống cuối.
            let chat_switched = self.prev_chat_id != active_chat;
            let first_msg_id = msgs.first().map(|m| m.id.clone()).unwrap_or_default();
            let total_entries = rows.len();
            let old_len = self.msg_list_state.item_count();
            let prepended_older = !chat_switched
                && !first_msg_id.is_empty()
                && !self.prev_first_msg_id.is_empty()
                && first_msg_id != self.prev_first_msg_id
                && total_entries > old_len
                && old_len > 0;

            if chat_switched || (self.prev_entry_count <= 3 && !msgs.is_empty()) {
                self.msg_list_state.reset(total_entries);
                self.msg_list_state.set_follow_mode(FollowMode::Tail);
                self.msg_list_state.scroll_to_end();
                self.msg_scrolled_up = false;
            } else if prepended_older {
                let was_following = self.msg_list_state.is_following_tail();
                let added = total_entries - old_len;
                self.msg_list_state.splice(2..2, added);
                if was_following {
                    self.msg_list_state.set_follow_mode(FollowMode::Tail);
                    self.msg_list_state.scroll_to_end();
                } else {
                    let prev_id = self.prev_first_msg_id.as_str();
                    let prev_msg_idx = msgs.iter().position(|m| m.id == prev_id);
                    let anchor_ix = prev_msg_idx
                        .and_then(|target_idx| {
                            rows.iter().position(|r| {
                                matches!(r, LineChatRow::Message { idx, .. } if *idx == target_idx)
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
            if scroll_seq != self.last_scroll_seq {
                self.last_scroll_seq = scroll_seq;
                self.msg_scrolled_up = false;
                self.msg_list_state.set_follow_mode(FollowMode::Tail);
                self.msg_list_state.scroll_to_end();
            }
            if focused_search_msg_idx != self.prev_search_focus_ix {
                self.prev_search_focus_ix = focused_search_msg_idx;
                if let Some(row_ix) = focused_search_row_ix {
                    self.msg_list_state.scroll_to_reveal_item(row_ix);
                }
            }
            self.prev_chat_id = active_chat.clone();
            self.prev_entry_count = total_entries;
            self.prev_first_msg_id = first_msg_id;

            let msgs_empty = msgs.is_empty();
            let sel_count = selected_imgs.len();
            let search_total = chat_search_hits.len();
            let search_hits_set: std::collections::HashSet<usize> =
                chat_search_hits.into_iter().collect();

            let rows_rc = Rc::new(rows);
            let msgs_rc = Rc::new(msgs);
            let media_thumbs_rc = Rc::new(media_thumbs.clone());
            let media_failed_rc = Rc::new(media_failed);
            let selected_imgs_rc = Rc::new(selected_imgs);
            let video_loading_rc = Rc::new(video_loading);
            let recalled_expanded_rc = Rc::new(self.recalled_expanded.clone());
            let search_hits_rc = Rc::new(search_hits_set);
            let active_title_rc = Rc::new(active_title.clone());
            let hovered_msg_rc = Rc::new(hovered_msg_id);
            let store_item = self.store.clone();
            let weak_view = cx.entity().downgrade();

            let msg_scroll = list(self.msg_list_state.clone(), move |row_ix, _window, cx| {
                let Some(row) = rows_rc.get(row_ix) else {
                    return div().into_any_element();
                };
                match row {
                    LineChatRow::TopPad => div().w_full().h(px(12.0)).into_any_element(),
                    LineChatRow::BottomPad => div().w_full().h(px(14.0)).into_any_element(),
                    LineChatRow::LoadOlder => {
                        let st_older_btn = st_older.clone();
                        div()
                            .w_full()
                            .px(px(16.0))
                            .pb(px(8.0))
                            .flex()
                            .justify_center()
                            .child(
                                div()
                                    .id("line-btn-load-older")
                                    .px(px(12.0))
                                    .py(px(4.5))
                                    .rounded_full()
                                    .bg(pal.surface)
                                    .border_1()
                                    .border_color(pal.border)
                                    .text_size(px(11.5))
                                    .text_color(pal.muted)
                                    .cursor_pointer()
                                    .hover(move |s| s.bg(pal.hover_subtle))
                                    .on_click(move |_, _, cx| {
                                        cx.stop_propagation();
                                        line_actions::line_load_older_messages(
                                            st_older_btn.clone(),
                                            cx,
                                        );
                                    })
                                    .child(if loading_older {
                                        "Đang tải thêm tin nhắn cũ…"
                                    } else {
                                        "⬆ Tải thêm tin nhắn cũ hơn"
                                    }),
                            )
                            .into_any_element()
                    }
                    LineChatRow::UnreadDivider => div()
                        .w_full()
                        .px(px(16.0))
                        .py(px(8.0))
                        .flex()
                        .items_center()
                        .gap(px(10.0))
                        .child(div().flex_1().h(px(1.0)).bg(pal.border))
                        .child(
                            div()
                                .px(px(12.0))
                                .py(px(3.0))
                                .rounded_full()
                                .bg(pal.surface)
                                .border_1()
                                .border_color(pal.border)
                                .text_size(px(11.0))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(pal.muted)
                                .child("Tin nhắn chưa đọc bên dưới"),
                        )
                        .child(div().flex_1().h(px(1.0)).bg(pal.border))
                        .into_any_element(),
                    LineChatRow::DaySep(day_lbl) => div()
                        .w_full()
                        .px(px(16.0))
                        .py(px(6.0))
                        .flex()
                        .justify_center()
                        .child(
                            div()
                                .px(px(11.0))
                                .py(px(3.0))
                                .rounded_full()
                                .bg(pal.surface)
                                .border_1()
                                .border_color(pal.border)
                                .text_size(px(11.0))
                                .text_color(pal.muted)
                                .child(day_lbl.clone()),
                        )
                        .into_any_element(),
                    LineChatRow::Message { idx, same_cluster } => {
                        let i = *idx;
                        let same_cluster = *same_cluster;
                        let Some(m) = msgs_rc.get(i) else {
                            return div().into_any_element();
                        };

                        let st_open_img = store_item.clone();
                        let st_sel_img = store_item.clone();
                        let st_play_vid = store_item.clone();
                        let msg_id_2 = m.id.clone();
                        let msg_id_3 = m.id.clone();
                        let msg_id_4 = m.id.clone();
                        let media_url_2 = m.media_url.clone();
                        let media_url_3 = m.media_url.clone();

                        let is_img_msg = m.msg_type == "image"
                            && (m.media_url.starts_with("line-obs://")
                                || m.media_url.starts_with("line-e2ee-img://"));
                        let is_vid_msg = m.msg_type == "video"
                            && (m.media_url.starts_with("line-obs-vid://")
                                || m.media_url.starts_with("line-e2ee-vid://"));
                        let stk_key = m
                            .media_url
                            .strip_prefix("line-stk://")
                            .map(|s| format!("stk:{s}"));
                        let stk_path = stk_key
                            .as_deref()
                            .and_then(|k| media_thumbs_rc.get(k).cloned());
                        let thumb_path = media_thumbs_rc.get(&m.id).cloned();
                        let is_selected = selected_imgs_rc.contains(&m.id);
                        let is_vid_busy = video_loading_rc.contains(&m.id);
                        let is_hovered = hovered_msg_rc.as_deref() == Some(m.id.as_str());
                        let show_sender = !m.mine && !m.sender_name.is_empty() && !same_cluster;

                        // Bong bóng tinh gọn chuẩn LINE PC — đã bỏ sạch mọi nút thừa bên dưới Ảnh, Video & tin nhắn
                        let bubble_inner: AnyElement = if m.unsent {
                            let has_orig = !m.orig_text.trim().is_empty()
                                || (!m.orig_msg_type.trim().is_empty() && m.orig_msg_type != "text");
                            let is_expanded = recalled_expanded_rc.contains(&m.id);
                            let mid_tog = m.id.clone();
                            let weak_rec = weak_view.clone();
                            let orig_preview = if !m.orig_text.trim().is_empty() {
                                m.orig_text.clone()
                            } else {
                                match m.orig_msg_type.as_str() {
                                    "image" => "[Hình ảnh đã thu hồi]".to_string(),
                                    "video" => "[Video đã thu hồi]".to_string(),
                                    "voice" => "[Tin nhắn thoại đã thu hồi]".to_string(),
                                    "file" => "[Tệp đính kèm đã thu hồi]".to_string(),
                                    _ => String::new(),
                                }
                            };
                            div()
                                .max_w(px(520.0))
                                .px(px(12.0))
                                .py(px(8.0))
                                .rounded(px(13.0))
                                .bg(pal.surface)
                                .border_1()
                                .border_color(pal.border)
                                .flex()
                                .flex_col()
                                .gap(px(5.0))
                                .child(
                                    div()
                                        .flex()
                                        .items_center()
                                        .gap(px(6.0))
                                        .child(icon(IconKind::History, 13.5, pal.muted))
                                        .child(
                                            div()
                                                .text_size(px(12.5))
                                                .text_color(pal.muted)
                                                .child("Tin nhắn đã được thu hồi"),
                                        )
                                        .when(has_orig, |el| {
                                            el.child(
                                                div()
                                                    .id(SharedString::from(format!("line-rec-tog-{i}")))
                                                    .px(px(7.0))
                                                    .py(px(2.0))
                                                    .rounded(px(6.0))
                                                    .bg(hexa(pal.accent_rgb, 0.14))
                                                    .text_size(px(11.0))
                                                    .font_weight(FontWeight::SEMIBOLD)
                                                    .text_color(pal.accent_fg)
                                                    .cursor_pointer()
                                                    .on_click(move |_, _, cx| {
                                                        cx.stop_propagation();
                                                        let mid_c = mid_tog.clone();
                                                        let _ = weak_rec.update(cx, |this, cx| {
                                                            if !this.recalled_expanded.remove(&mid_c) {
                                                                this.recalled_expanded.insert(mid_c);
                                                            }
                                                            cx.notify();
                                                        });
                                                    })
                                                    .child(if is_expanded {
                                                        "Ẩn gốc"
                                                    } else {
                                                        "Xem nội dung gốc"
                                                    }),
                                            )
                                        }),
                                )
                                .when(has_orig && is_expanded, |el| {
                                    el.child(
                                        div()
                                            .px(px(8.0))
                                            .py(px(5.0))
                                            .rounded(px(7.0))
                                            .bg(pal.chat_bg)
                                            .border_1()
                                            .border_color(pal.border)
                                            .text_size(px(12.5))
                                            .text_color(pal.text)
                                            .child(orig_preview),
                                    )
                                })
                                .into_any_element()
                        } else if let Some(sp) = stk_path.filter(|_| m.msg_type == "sticker") {
                            render_line_cached_img(
                                &store_item,
                                &sp,
                                160,
                                124.0,
                                124.0,
                                ObjectFit::Contain,
                                pal,
                                cx,
                            )
                        } else if is_img_msg {
                            let img_preview: AnyElement = if let Some(p) = thumb_path {
                                div()
                                    .id(SharedString::from(format!("line-img-open-{i}")))
                                    .relative()
                                    .w(px(236.0))
                                    .h(px(236.0))
                                    .rounded(px(11.0))
                                    .overflow_hidden()
                                    .border_1()
                                    .border_color(if is_selected {
                                        pal.accent
                                    } else {
                                        pal.border
                                    })
                                    .cursor_pointer()
                                    .on_click(move |_, _, cx| {
                                        cx.stop_propagation();
                                        if select_img_mode {
                                            line_actions::line_toggle_select_img(
                                                st_sel_img.clone(),
                                                msg_id_3.clone(),
                                                cx,
                                            );
                                        } else {
                                            line_actions::line_open_message_image_full(
                                                st_open_img.clone(),
                                                msg_id_2.clone(),
                                                media_url_2.clone(),
                                                cx,
                                            );
                                        }
                                    })
                                    .child(render_line_cached_img(
                                        &store_item,
                                        &p,
                                        360,
                                        236.0,
                                        236.0,
                                        ObjectFit::Cover,
                                        pal,
                                        cx,
                                    ))
                                    .when(select_img_mode || is_selected, |el| {
                                        el.child(
                                            div()
                                                .absolute()
                                                .top(px(8.0))
                                                .right(px(8.0))
                                                .size(px(22.0))
                                                .rounded_full()
                                                .bg(if is_selected {
                                                    pal.accent
                                                } else {
                                                    hexa(0x000000, 0.45)
                                                })
                                                .border_1()
                                                .border_color(hexa(0xffffff, 0.9))
                                                .flex()
                                                .items_center()
                                                .justify_center()
                                                .text_size(px(12.0))
                                                .font_weight(FontWeight::BOLD)
                                                .text_color(hexa(0xffffff, 1.0))
                                                .child(if is_selected { "✓" } else { "" }),
                                        )
                                    })
                                    .into_any_element()
                            } else if let Some(err_msg) = media_failed_rc.get(&m.id).cloned() {
                                let st_retry = store_item.clone();
                                let retry_id = m.id.clone();
                                let retry_url = m.media_url.clone();
                                div()
                                    .id(SharedString::from(format!("line-img-retry-{i}")))
                                    .w(px(220.0))
                                    .h(px(120.0))
                                    .px(px(12.0))
                                    .rounded(px(11.0))
                                    .bg(pal.surface)
                                    .border_1()
                                    .border_color(pal.border)
                                    .flex()
                                    .flex_col()
                                    .items_center()
                                    .justify_center()
                                    .gap(px(5.0))
                                    .cursor_pointer()
                                    .hover(move |s| s.bg(pal.hover_subtle))
                                    .on_click(move |_, _, cx| {
                                        cx.stop_propagation();
                                        line_actions::line_retry_media_thumb(
                                            st_retry.clone(),
                                            retry_id.clone(),
                                            retry_url.clone(),
                                            false,
                                            cx,
                                        );
                                    })
                                    .child(icon(IconKind::Refresh, 16.0, pal.muted))
                                    .child(
                                        div()
                                            .text_size(px(11.5))
                                            .text_color(pal.muted)
                                            .text_center()
                                            .child(err_msg),
                                    )
                                    .into_any_element()
                            } else {
                                div()
                                    .w(px(220.0))
                                    .h(px(140.0))
                                    .rounded(px(11.0))
                                    .bg(pal.surface)
                                    .border_1()
                                    .border_color(pal.border)
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .text_size(px(12.0))
                                    .text_color(pal.muted)
                                    .child("Đang tải ảnh…")
                                    .into_any_element()
                            };
                            img_preview
                        } else if is_vid_msg {
                            let dur_badge = extract_video_duration(&m.text);
                            if let Some(p) = thumb_path {
                                div()
                                    .id(SharedString::from(format!("line-vid-play-{i}")))
                                    .relative()
                                    .w(px(256.0))
                                    .h(px(158.0))
                                    .rounded(px(11.0))
                                    .overflow_hidden()
                                    .border_1()
                                    .border_color(pal.border)
                                    .cursor_pointer()
                                    .on_click(move |_, _, cx| {
                                        cx.stop_propagation();
                                        line_actions::line_play_video(
                                            st_play_vid.clone(),
                                            msg_id_4.clone(),
                                            media_url_3.clone(),
                                            cx,
                                        );
                                    })
                                    .child(render_line_cached_img(
                                        &store_item,
                                        &p,
                                        320,
                                        256.0,
                                        158.0,
                                        ObjectFit::Cover,
                                        pal,
                                        cx,
                                    ))
                                    .child(
                                        div()
                                            .absolute()
                                            .inset_0()
                                            .bg(hexa(0x000000, 0.25))
                                            .flex()
                                            .items_center()
                                            .justify_center()
                                            .child(
                                                div()
                                                    .size(px(44.0))
                                                    .rounded_full()
                                                    .bg(hexa(0x000000, 0.65))
                                                    .flex()
                                                    .items_center()
                                                    .justify_center()
                                                    .text_size(px(16.0))
                                                    .font_weight(FontWeight::BOLD)
                                                    .text_color(hexa(0xffffff, 1.0))
                                                    .child(if is_vid_busy { "…" } else { "▶" }),
                                            ),
                                    )
                                    .when(!dur_badge.is_empty(), |el| {
                                        el.child(
                                            div()
                                                .absolute()
                                                .bottom(px(7.0))
                                                .left(px(7.0))
                                                .px(px(6.0))
                                                .py(px(2.0))
                                                .rounded(px(5.0))
                                                .bg(hexa(0x000000, 0.65))
                                                .text_size(px(10.5))
                                                .font_weight(FontWeight::SEMIBOLD)
                                                .text_color(hexa(0xffffff, 1.0))
                                                .child(dur_badge),
                                        )
                                    })
                                    .into_any_element()
                            } else {
                                div()
                                    .id(SharedString::from(format!("line-vid-play-plain-{i}")))
                                    .relative()
                                    .w(px(240.0))
                                    .h(px(136.0))
                                    .rounded(px(11.0))
                                    .bg(hexa(0x0F172A, 0.85))
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .cursor_pointer()
                                    .on_click(move |_, _, cx| {
                                        cx.stop_propagation();
                                        line_actions::line_play_video(
                                            st_play_vid.clone(),
                                            msg_id_4.clone(),
                                            media_url_3.clone(),
                                            cx,
                                        );
                                    })
                                    .child(
                                        div()
                                            .size(px(44.0))
                                            .rounded_full()
                                            .bg(hexa(0xffffff, 0.18))
                                            .flex()
                                            .items_center()
                                            .justify_center()
                                            .text_size(px(16.0))
                                            .text_color(hexa(0xffffff, 1.0))
                                            .child(if is_vid_busy { "…" } else { "▶" }),
                                    )
                                    .when(!dur_badge.is_empty(), |el| {
                                        el.child(
                                            div()
                                                .absolute()
                                                .bottom(px(7.0))
                                                .left(px(7.0))
                                                .px(px(6.0))
                                                .py(px(2.0))
                                                .rounded(px(5.0))
                                                .bg(hexa(0x000000, 0.65))
                                                .text_size(px(10.5))
                                                .text_color(hexa(0xffffff, 1.0))
                                                .child(dur_badge),
                                        )
                                    })
                                    .into_any_element()
                            }
                        } else if m.msg_type == "voice" && !m.media_url.is_empty() {
                            let st_v = store_item.clone();
                            let vid = m.id.clone();
                            let vurl = m.media_url.clone();
                            let vkey = format!("line-voice:{}", m.id);
                            let (is_playing, elapsed_ms) = {
                                let s = store_item.read(cx);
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
                                ((elapsed_ms / 250) % 12 + 1) as usize
                            } else {
                                0
                            };
                            let mut bars_el = div().flex().items_center().gap(px(2.5)).h(px(20.0));
                            let pattern: [f32; 12] = [6.0, 12.0, 17.0, 9.0, 15.0, 19.0, 11.0, 16.0, 8.0, 14.0, 10.0, 6.0];
                            for (bi, bh) in pattern.iter().enumerate() {
                                let lit = is_playing && bi < active_bars;
                                bars_el = bars_el.child(
                                    div()
                                        .w(px(2.5))
                                        .h(px(*bh))
                                        .rounded_full()
                                        .bg(if lit {
                                            pal.accent
                                        } else {
                                            hexa(pal.accent_rgb, 0.35)
                                        }),
                                );
                            }
                            div()
                                .max_w(px(320.0))
                                .px(px(12.0))
                                .py(px(9.0))
                                .rounded(px(12.0))
                                .bg(if m.mine {
                                    pal.mine
                                } else if pal.is_dark {
                                    pal.surface2
                                } else {
                                    pal.surface
                                })
                                .border_1()
                                .border_color(if m.mine {
                                    pal.mine_border
                                } else {
                                    pal.border
                                })
                                .flex()
                                .items_center()
                                .gap(px(9.0))
                                .child(
                                    div()
                                        .id(SharedString::from(format!("line-voice-play-{i}")))
                                        .px(px(10.0))
                                        .py(px(4.5))
                                        .rounded_full()
                                        .bg(pal.accent_soft)
                                        .text_size(px(12.0))
                                        .font_weight(FontWeight::BOLD)
                                        .text_color(pal.accent_fg)
                                        .cursor_pointer()
                                        .on_click(move |_, _, cx| {
                                            cx.stop_propagation();
                                            line_actions::line_play_voice(
                                                st_v.clone(),
                                                vid.clone(),
                                                vurl.clone(),
                                                cx,
                                            );
                                        })
                                        .child(if is_playing { "⏸ Dừng" } else { "▶ Nghe" }),
                                )
                                .child(bars_el)
                                .child(
                                    div()
                                        .text_size(px(11.5))
                                        .text_color(pal.text)
                                        .child(if is_playing {
                                            crate::system::voice_recorder::format_rec_timer(elapsed_ms)
                                        } else {
                                            m.text.clone()
                                        }),
                                )
                                .into_any_element()
                        } else if m.msg_type == "file" && !m.media_url.is_empty() {
                            let st_fo = store_item.clone();
                            let fid1 = m.id.clone();
                            let furl1 = m.media_url.clone();
                            div()
                                .id(SharedString::from(format!("line-file-open-{i}")))
                                .max_w(px(320.0))
                                .px(px(12.0))
                                .py(px(9.0))
                                .rounded(px(12.0))
                                .bg(if m.mine {
                                    pal.mine
                                } else if pal.is_dark {
                                    pal.surface2
                                } else {
                                    pal.surface
                                })
                                .border_1()
                                .border_color(if m.mine {
                                    pal.mine_border
                                } else {
                                    pal.border
                                })
                                .flex()
                                .items_center()
                                .gap(px(8.0))
                                .cursor_pointer()
                                .on_click(move |_, _, cx| {
                                    cx.stop_propagation();
                                    line_actions::line_open_or_save_file(
                                        st_fo.clone(),
                                        fid1.clone(),
                                        furl1.clone(),
                                        false,
                                        cx,
                                    );
                                })
                                .child(icon(
                                    IconKind::Paperclip,
                                    15.0,
                                    if m.mine { pal.accent_fg } else { pal.muted },
                                ))
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w_0()
                                        .text_size(px(13.0))
                                        .font_weight(FontWeight::MEDIUM)
                                        .text_color(pal.text)
                                        .truncate()
                                        .child(m.text.clone()),
                                )
                                .into_any_element()
                        } else if m.msg_type == "call" {
                            div()
                                .px(px(13.0))
                                .py(px(8.0))
                                .rounded(px(12.0))
                                .bg(pal.accent_soft)
                                .border_1()
                                .border_color(pal.accent_border)
                                .text_size(px(12.5))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(pal.text)
                                .child(m.text.clone())
                                .into_any_element()
                        } else {
                            let quoted_text = if !m.reply_to_id.is_empty() {
                                msgs_rc
                                    .iter()
                                    .find(|x| x.id == m.reply_to_id)
                                    .map(|x| x.text.clone())
                                    .unwrap_or_else(|| format!("Tin nhắn #{}", m.reply_to_id))
                            } else {
                                String::new()
                            };
                            div()
                                .max_w(px(520.0))
                                .px(px(12.0))
                                .py(px(8.0))
                                .rounded(px(13.0))
                                .bg(if m.mine {
                                    pal.mine
                                } else if pal.is_dark {
                                    pal.surface2
                                } else {
                                    pal.surface
                                })
                                .border_1()
                                .border_color(if m.mine {
                                    pal.mine_border
                                } else {
                                    pal.border
                                })
                                .flex()
                                .flex_col()
                                .gap(px(4.0))
                                .when(!quoted_text.is_empty(), |el| {
                                    el.child(
                                        div()
                                            .px(px(8.0))
                                            .py(px(4.0))
                                            .rounded(px(6.0))
                                            .bg(pal.hover_subtle)
                                            .text_size(px(11.0))
                                            .text_color(pal.muted)
                                            .truncate()
                                            .child(format!("↩ {quoted_text}")),
                                    )
                                })
                                .child(render_line_text_with_mentions(&m.text, m.mine, pal, i))
                                .children(crate::app::translate::render_translation_box(
                                    &store_item,
                                    &crate::app::translate::line_msg_key(&m.id),
                                    &m.text,
                                    m.mine && pal.is_dark,
                                    pal,
                                    cx,
                                ))
                                .into_any_element()
                        };

                        // Bọc toàn bong bóng bằng chuột phải mở Menu LINE PC (`line_msg_menu`)
                        let is_search_match = search_hits_rc.contains(&i);
                        let is_search_focused = focused_search_msg_idx == Some(i);
                        let st_rm = store_item.clone();
                        let mid_rm = m.id.clone();
                        let bubble_wrapped = div()
                            .id(SharedString::from(format!("line-bub-{i}")))
                            .when(is_search_match, |el| {
                                el.rounded(px(14.0))
                                    .border_2()
                                    .border_color(if is_search_focused {
                                        hex(0xF59E0B)
                                    } else {
                                        pal.accent
                                    })
                            })
                            .on_mouse_down(MouseButton::Right, move |ev, _, cx| {
                                cx.stop_propagation();
                                let x = f32::from(ev.position.x) as f64;
                                let y = f32::from(ev.position.y) as f64;
                                st_rm.update(cx, |s, cx| {
                                    s.close_popovers();
                                    s.line_msg_menu = Some((mid_rm.clone(), x, y));
                                    cx.notify();
                                });
                            })
                            .child(bubble_inner);

                        // Giờ gửi HH:mm + nhãn "Đã đọc" đặt tinh tế bên hông bong bóng chuẩn LINE PC
                        let time_str = fmt_time_hm(m.ts);
                        let side_meta = div()
                            .flex()
                            .flex_col()
                            .justify_end()
                            .when(m.mine, |el| el.items_end())
                            .when(!m.mine, |el| el.items_start())
                            .gap(px(1.0))
                            .pb(px(2.0))
                            .when(m.mine && !m.unsent, |el| {
                                el.child(
                                    div()
                                        .text_size(px(9.5))
                                        .text_color(pal.muted)
                                        .child("Đã đọc"),
                                )
                            })
                            .when(!time_str.is_empty(), |el| {
                                el.child(
                                    div()
                                        .text_size(px(10.0))
                                        .text_color(pal.muted)
                                        .child(time_str),
                                )
                            });

                        // Dải 3 nút icon nổi siêu gọn chỉ hiện khi rê chuột (Hover Action Bar)
                        let hover_bar: Option<AnyElement> = if is_hovered && !m.unsent {
                            let st_hr = store_item.clone();
                            let st_hl = store_item.clone();
                            let st_hm = store_item.clone();
                            let m_hr = m.clone();
                            let mid_hl = m.id.clone();
                            let mid_hm = m.id.clone();
                            Some(
                                div()
                                    .px(px(4.0))
                                    .py(px(2.0))
                                    .rounded_full()
                                    .bg(pal.surface)
                                    .border_1()
                                    .border_color(pal.border)
                                    .flex()
                                    .items_center()
                                    .gap(px(2.0))
                                    .child(
                                        div()
                                            .id(SharedString::from(format!("line-hov-rep-{i}")))
                                            .size(px(24.0))
                                            .rounded_full()
                                            .flex()
                                            .items_center()
                                            .justify_center()
                                            .cursor_pointer()
                                            .hover(move |s| s.bg(pal.hover_subtle))
                                            .on_click(move |_, _, cx| {
                                                cx.stop_propagation();
                                                line_actions::line_set_reply(
                                                    st_hr.clone(),
                                                    Some(m_hr.clone()),
                                                    cx,
                                                );
                                            })
                                            .child(icon(IconKind::Reply, 12.5, pal.muted)),
                                    )
                                    .child(
                                        div()
                                            .id(SharedString::from(format!("line-hov-like-{i}")))
                                            .size(px(24.0))
                                            .rounded_full()
                                            .flex()
                                            .items_center()
                                            .justify_center()
                                            .text_size(px(12.0))
                                            .cursor_pointer()
                                            .hover(move |s| s.bg(pal.hover_subtle))
                                            .on_click(move |_, _, cx| {
                                                cx.stop_propagation();
                                                line_actions::line_react_message(
                                                    st_hl.clone(),
                                                    mid_hl.clone(),
                                                    2,
                                                    cx,
                                                );
                                            })
                                            .child("👍"),
                                    )
                                    .child(
                                        div()
                                            .id(SharedString::from(format!("line-hov-more-{i}")))
                                            .size(px(24.0))
                                            .rounded_full()
                                            .flex()
                                            .items_center()
                                            .justify_center()
                                            .cursor_pointer()
                                            .hover(move |s| s.bg(pal.hover_subtle))
                                            .on_mouse_down(MouseButton::Left, move |ev, _, cx| {
                                                cx.stop_propagation();
                                                let x = f32::from(ev.position.x) as f64;
                                                let y = f32::from(ev.position.y) as f64;
                                                st_hm.update(cx, |s, cx| {
                                                    s.close_popovers();
                                                    s.line_msg_menu = Some((mid_hm.clone(), x, y));
                                                    cx.notify();
                                                });
                                            })
                                            .child(icon(IconKind::MoreHoriz, 13.0, pal.muted)),
                                    )
                                    .into_any_element(),
                            )
                        } else {
                            None
                        };

                        let st_hov = store_item.clone();
                        let mid_hov = m.id.clone();
                        let mut msg_row_body = div().flex().items_end().gap(px(6.0));
                        if m.mine {
                            if let Some(hb) = hover_bar {
                                msg_row_body = msg_row_body.child(hb);
                            }
                            msg_row_body = msg_row_body.child(side_meta).child(bubble_wrapped);
                        } else {
                            if is_group_chat {
                                if !same_cluster {
                                    let s_av = media_thumbs_rc.get(&format!("av:{}", m.sender_id));
                                    let s_name = if m.sender_name.trim().is_empty() {
                                        active_title_rc.as_str()
                                    } else {
                                        m.sender_name.as_str()
                                    };
                                    msg_row_body = msg_row_body.child(render_line_avatar(
                                        &store_item,
                                        s_av,
                                        s_name,
                                        28.0,
                                        false,
                                        pal.chat_bg,
                                        pal,
                                        cx,
                                    ));
                                } else {
                                    msg_row_body =
                                        msg_row_body.child(div().w(px(28.0)).flex_shrink_0());
                                }
                            }
                            msg_row_body = msg_row_body.child(bubble_wrapped).child(side_meta);
                            if let Some(hb) = hover_bar {
                                msg_row_body = msg_row_body.child(hb);
                            }
                        }

                        div()
                            .id(SharedString::from(format!("line-msg-{i}")))
                            .w_full()
                            .px(px(16.0))
                            .pt(if same_cluster { px(2.0) } else { px(8.0) })
                            .pb(px(2.0))
                            .flex()
                            .flex_col()
                            .when(m.mine, |el| el.items_end())
                            .when(!m.mine, |el| el.items_start())
                            .gap(px(2.0))
                            .on_hover(move |hovered, _, cx| {
                                let mid_c = mid_hov.clone();
                                st_hov.update(cx, |s, cx| {
                                    if *hovered {
                                        if s.line_hovered_msg_id.as_deref() != Some(mid_c.as_str())
                                        {
                                            s.line_hovered_msg_id = Some(mid_c);
                                            cx.notify();
                                        }
                                    } else if s.line_hovered_msg_id.as_deref()
                                        == Some(mid_c.as_str())
                                    {
                                        s.line_hovered_msg_id = None;
                                        cx.notify();
                                    }
                                });
                            })
                            .when(show_sender, |el| {
                                el.child(
                                    div()
                                        .pl(if is_group_chat { px(36.0) } else { px(4.0) })
                                        .pr(px(4.0))
                                        .text_size(px(11.0))
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(pal.muted)
                                        .child(m.sender_name.clone()),
                                )
                            })
                            .child(msg_row_body)
                            .when(!m.reactions.is_empty(), |el| {
                                el.child(
                                    div()
                                        .px(px(7.0))
                                        .py(px(1.5))
                                        .rounded_full()
                                        .bg(pal.surface)
                                        .border_1()
                                        .border_color(pal.border)
                                        .text_size(px(11.0))
                                        .child(m.reactions.clone()),
                                )
                            })
                            .into_any_element()
                    }
                }
            })
            .size_full();

            let st_pick_img = self.store.clone();
            let st_pick_vid = self.store.clone();
            let st_pick_file = self.store.clone();
            let st_chat_alb = self.store.clone();
            let st_call = self.store.clone();
            let st_mute_hdr = self.store.clone();
            let st_hdr_menu = self.store.clone();
            let st_srch_btn = self.store.clone();
            let st_srch_prev = self.store.clone();
            let st_srch_next = self.store.clone();
            let st_srch_cls = self.store.clone();
            let st_km_comp = self.store.clone();
            let st_att_tog = self.store.clone();
            let st_cap_tog = self.store.clone();
            let st_emo_tog = self.store.clone();
            let st_dl_sel = self.store.clone();
            let st_clr_sel = self.store.clone();
            let st_clr_rep = self.store.clone();
            let is_pinned = active_conv.as_ref().map(|c| c.pinned).unwrap_or(false);
            let is_muted = active_conv.as_ref().map(|c| c.muted).unwrap_or(false);
            let active_cid_1 = active_chat.clone().unwrap_or_default();
            let active_cid_2 = active_cid_1.clone();
            let is_active_keep_memo = !my_mid.is_empty() && active_cid_1 == my_mid;
            let member_n = active_conv
                .as_ref()
                .map(|c| c.member_count)
                .unwrap_or(0)
                .max(group_members_len as i64);
            let active_title_clean = crate::ui::common::single_line_text(&active_title);
            let header_display_title = if is_active_keep_memo {
                "Keep Memo".to_string()
            } else if is_group_chat && member_n > 0 {
                format!("{active_title_clean} ({member_n})")
            } else {
                active_title_clean
            };
            let header_title_tooltip = header_display_title.clone();
            let header_av = media_thumbs.get(&format!("av:{active_cid_1}"));
            let header_av_el = if is_active_keep_memo {
                div()
                    .size(px(34.0))
                    .rounded_full()
                    .bg(pal.accent)
                    .flex_shrink_0()
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(icon(IconKind::Cloud, 16.0, pal.accent_ink))
                    .into_any_element()
            } else {
                render_line_avatar(
                    &self.store,
                    header_av,
                    &active_title,
                    34.0,
                    is_group_chat,
                    pal.surface,
                    pal,
                    cx,
                )
            };
            let header_subtitle = if is_active_keep_memo {
                "Ghi chú cá nhân của bạn trên LINE".to_string()
            } else if is_group_chat {
                if member_n > 0 {
                    format!("Nhóm LINE · {member_n} thành viên")
                } else {
                    "Nhóm LINE".to_string()
                }
            } else {
                "LINE Cá nhân".to_string()
            };
            let search_cur_display = if search_total == 0 {
                0
            } else {
                chat_search_idx.min(search_total - 1) + 1
            };

            let announced_text = active_conv
                .as_ref()
                .map(|c| c.announced_text.clone())
                .unwrap_or_default();
            let active_cid_ann = active_cid_1.clone();
            let st_unann = self.store.clone();

            // Kiểm tra vị trí cuộn ảo hoá để hiển thị nút nổi "Xuống cuối" ở góc dưới-phải khung chat LINE
            let show_line_scroll_bottom = !msgs_empty && self.msg_scrolled_up;

            let msg_stage = div()
                .relative()
                .flex_1()
                .min_h(px(0.0))
                .w_full()
                .overflow_hidden()
                .child(msg_scroll)
                .when(show_line_scroll_bottom, |el| {
                    el.child(
                        div()
                            .id("line-to-bottom-fab")
                            .absolute()
                            .right(px(16.0))
                            .bottom(px(14.0))
                            .h(px(36.0))
                            .px(px(12.0))
                            .rounded_full()
                            .bg(pal.surface)
                            .border_1()
                            .border_color(pal.border_strong)
                            .shadow_lg()
                            .flex()
                            .items_center()
                            .gap(px(6.0))
                            .cursor_pointer()
                            .hover(move |s| s.bg(pal.surface2))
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
                                    .text_color(pal.text)
                                    .child("Xuống cuối"),
                            )
                            .child(icon(IconKind::ChevronDown, 15.0, pal.text)),
                    )
                });

            // Tính popup gợi ý `@tag` thành viên / `@Tất cả` cho ô soạn tin LINE
            let cur_draft = self.draft_input.read(cx).value().to_string();
            let mention_popup: Option<AnyElement> = self
                .compute_mention_candidates(
                    &cur_draft,
                    is_group_chat,
                    &group_members,
                    active_conv.as_ref(),
                )
                .map(|(at_byte, _q, include_all, cand_list)| {
                    let total = usize::from(include_all) + cand_list.len();
                    let sel = self.mention_sel_idx.min(total.saturating_sub(1));
                    let mut list_box = div()
                        .id("line-mention-popup")
                        .absolute()
                        .left(px(12.0))
                        .right(px(12.0))
                        .bottom(px(112.0))
                        .max_h(px(270.0))
                        .overflow_y_scroll()
                        .p(px(6.0))
                        .rounded(px(12.0))
                        .bg(pal.glass)
                        .border_1()
                        .border_color(pal.border_strong)
                        .shadow_lg()
                        .occlude()
                        .flex()
                        .flex_col()
                        .gap(px(2.0))
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .child(
                            div()
                                .px(px(8.0))
                                .py(px(4.0))
                                .flex()
                                .items_center()
                                .justify_between()
                                .child(
                                    div()
                                        .text_size(px(11.0))
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(pal.muted)
                                        .child("Tag tên thành viên (↑↓ chọn · Enter chèn · Esc đóng)"),
                                )
                                .child(
                                    div()
                                        .id("line-mention-close")
                                        .text_size(px(11.0))
                                        .text_color(pal.muted)
                                        .cursor_pointer()
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            cx.stop_propagation();
                                            this.mention_dismissed_at = Some(at_byte);
                                            cx.notify();
                                        }))
                                        .child("✕"),
                                ),
                        );

                    let mut row_i = 0usize;
                    if include_all {
                        let is_sel = sel == row_i;
                        list_box = list_box.child(
                            div()
                                .id("line-mention-all")
                                .w_full()
                                .px(px(8.0))
                                .py(px(7.0))
                                .rounded(px(8.0))
                                .bg(if is_sel {
                                    hexa(pal.accent_rgb, 0.16)
                                } else {
                                    gpui::transparent_black()
                                })
                                .flex()
                                .items_center()
                                .gap(px(9.0))
                                .cursor_pointer()
                                .hover(move |s| s.bg(pal.hover_subtle))
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    cx.stop_propagation();
                                    this.accept_mention_candidate(
                                        at_byte,
                                        line_app::LineMentionTarget {
                                            mid: String::new(),
                                            name: "Tất cả".to_string(),
                                            is_all: true,
                                        },
                                        window,
                                        cx,
                                    );
                                }))
                                .child(
                                    div()
                                        .size(px(28.0))
                                        .rounded_full()
                                        .bg(pal.accent)
                                        .flex_shrink_0()
                                        .flex()
                                        .items_center()
                                        .justify_center()
                                        .child(icon(IconKind::Users, 14.0, pal.accent_ink)),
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
                                                .font_weight(FontWeight::BOLD)
                                                .text_color(pal.accent_fg)
                                                .child("@Tất cả"),
                                        )
                                        .child(
                                            div()
                                                .text_size(px(11.0))
                                                .text_color(pal.muted)
                                                .child("Thông báo tới toàn bộ thành viên trong nhóm"),
                                        ),
                                ),
                        );
                        row_i += 1;
                    }

                    for m in cand_list {
                        let is_sel = sel == row_i;
                        let m_mid = m.mid.clone();
                        let m_name = m.name.clone();
                        let m_av = media_thumbs.get(&format!("av:{}", m.mid));
                        list_box = list_box.child(
                            div()
                                .id(SharedString::from(format!("line-mention-item-{row_i}")))
                                .w_full()
                                .px(px(8.0))
                                .py(px(6.0))
                                .rounded(px(8.0))
                                .bg(if is_sel {
                                    hexa(pal.accent_rgb, 0.16)
                                } else {
                                    gpui::transparent_black()
                                })
                                .flex()
                                .items_center()
                                .gap(px(9.0))
                                .cursor_pointer()
                                .hover(move |s| s.bg(pal.hover_subtle))
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    cx.stop_propagation();
                                    this.accept_mention_candidate(
                                        at_byte,
                                        line_app::LineMentionTarget {
                                            mid: m_mid.clone(),
                                            name: m_name.clone(),
                                            is_all: false,
                                        },
                                        window,
                                        cx,
                                    );
                                }))
                                .child(render_line_avatar(
                                    &self.store,
                                    m_av,
                                    &m.name,
                                    28.0,
                                    false,
                                    pal.glass,
                                    pal,
                                    cx,
                                ))
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w_0()
                                        .text_size(px(12.5))
                                        .font_weight(FontWeight::MEDIUM)
                                        .text_color(pal.text)
                                        .truncate()
                                        .child(m.name.clone()),
                                ),
                        );
                        row_i += 1;
                    }

                    list_box.into_any_element()
                });

            // Header khung chat tối giản chuẩn Ảnh 1 & Ảnh 3 LINE PC: đúng 4 icon góc phải (🔍 · 📞 · 📋 · ⋮)
            let st_drop_line = self.store.clone();
            let st_paste_stage = self.store.clone();
            let line_drop_border = pal.accent;
            div()
                .relative()
                .flex_1()
                .h_full()
                .bg(pal.chat_bg)
                .flex()
                .flex_col()
                .drag_over::<ExternalPaths>(move |style, _, _, _| {
                    style
                        .bg(hexa(pal.accent_rgb, 0.08))
                        .border_2()
                        .border_color(line_drop_border)
                })
                .on_drop::<ExternalPaths>(move |paths, _window, cx| {
                    let list: Vec<std::path::PathBuf> = paths.paths().to_vec();
                    if !list.is_empty() {
                        line_actions::line_send_dropped_files(st_drop_line.clone(), list, cx);
                    }
                })
                .on_key_down(move |ev: &gpui::KeyDownEvent, _window, cx| {
                    let ctrl = ev.keystroke.modifiers.control || ev.keystroke.modifiers.platform;
                    if ctrl
                        && ev.keystroke.key.eq_ignore_ascii_case("v")
                        && line_actions::line_try_paste_clipboard_image(st_paste_stage.clone(), cx)
                    {
                        cx.stop_propagation();
                    }
                })
                .child(
                    div()
                        .px(px(14.0))
                        .py(px(9.0))
                        .bg(pal.surface)
                        .border_b_1()
                        .border_color(pal.border)
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap(px(8.0))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .overflow_hidden()
                                .flex()
                                .items_center()
                                .gap(px(10.0))
                                .child(div().flex_shrink_0().child(header_av_el))
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w_0()
                                        .overflow_hidden()
                                        .flex()
                                        .flex_col()
                                        .child(
                                            div()
                                                .w_full()
                                                .min_w_0()
                                                .overflow_hidden()
                                                .flex()
                                                .items_center()
                                                .gap(px(6.0))
                                                .child(
                                                    div()
                                                        .id("line-hdr-title")
                                                        .min_w_0()
                                                        .overflow_hidden()
                                                        .whitespace_nowrap()
                                                        .text_size(px(14.0))
                                                        .font_weight(FontWeight::BOLD)
                                                        .text_color(pal.text)
                                                        .truncate()
                                                        .tooltip(move |window, cx| {
                                                            Tooltip::new(header_title_tooltip.clone())
                                                                .build(window, cx)
                                                        })
                                                        .child(header_display_title),
                                                )
                                                .when(is_pinned, |el| {
                                                    el.child(
                                                        div().flex_shrink_0().child(icon(
                                                            IconKind::Pin,
                                                            12.5,
                                                            pal.accent_fg,
                                                        )),
                                                    )
                                                })
                                                .when(is_muted, |el| {
                                                    el.child(
                                                        div()
                                                            .id("line-hdr-unmute-inline")
                                                            .flex_shrink_0()
                                                            .cursor_pointer()
                                                            .tooltip(|window, cx| {
                                                                Tooltip::new("Đang tắt thông báo · Bấm để bật lại")
                                                                    .build(window, cx)
                                                            })
                                                            .on_click(move |_, _, cx| {
                                                                cx.stop_propagation();
                                                                line_actions::line_toggle_mute_chat(
                                                                    st_mute_hdr.clone(),
                                                                    active_cid_2.clone(),
                                                                    cx,
                                                                );
                                                            })
                                                            .child(icon(
                                                                IconKind::Mute,
                                                                13.0,
                                                                pal.muted,
                                                            )),
                                                    )
                                                }),
                                        )
                                        .child(
                                            div()
                                                .w_full()
                                                .min_w_0()
                                                .overflow_hidden()
                                                .whitespace_nowrap()
                                                .text_size(px(11.0))
                                                .text_color(pal.muted)
                                                .truncate()
                                                .child(crate::ui::common::single_line_text(&header_subtitle)),
                                        ),
                                ),
                        )
                        .child(
                            div()
                                .flex_shrink_0()
                                .flex()
                                .items_center()
                                .gap(px(4.0))
                                .when(sel_count > 0, |el| {
                                    el.child(
                                        div()
                                            .id("line-btn-dl-selected-imgs")
                                            .px(px(10.0))
                                            .py(px(5.0))
                                            .rounded(px(8.0))
                                            .bg(pal.accent)
                                            .text_size(px(12.0))
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(pal.accent_ink)
                                            .cursor_pointer()
                                            .on_click(move |_, _, cx| {
                                                cx.stop_propagation();
                                                line_actions::line_download_selected_images(
                                                    st_dl_sel.clone(),
                                                    cx,
                                                );
                                            })
                                            .child(format!("Tải {sel_count} ảnh (.jpg)")),
                                    )
                                    .child(
                                        div()
                                            .id("line-btn-clr-selected-imgs")
                                            .px(px(8.0))
                                            .py(px(5.0))
                                            .rounded(px(8.0))
                                            .bg(pal.hover_subtle)
                                            .text_size(px(11.5))
                                            .text_color(pal.muted)
                                            .cursor_pointer()
                                            .on_click(move |_, _, cx| {
                                                cx.stop_propagation();
                                                line_actions::line_clear_selected_imgs(
                                                    st_clr_sel.clone(),
                                                    cx,
                                                );
                                            })
                                            .child("Bỏ chọn"),
                                    )
                                })
                                // 1. Icon 🔍 Tìm kiếm trong hội thoại này
                                .child(
                                    div()
                                        .id("line-chat-search-btn")
                                        .size(px(32.0))
                                        .rounded(px(8.0))
                                        .bg(if chat_search_open {
                                            hexa(pal.accent_rgb, 0.16)
                                        } else {
                                            gpui::transparent_black()
                                        })
                                        .flex()
                                        .items_center()
                                        .justify_center()
                                        .cursor_pointer()
                                        .hover(move |s| s.bg(pal.hover_subtle))
                                        .tooltip(|window, cx| {
                                            Tooltip::new("Tìm tin nhắn trong phòng này").build(window, cx)
                                        })
                                        .on_click(move |_, _, cx| {
                                            cx.stop_propagation();
                                            line_actions::line_toggle_chat_search(
                                                st_srch_btn.clone(),
                                                !chat_search_open,
                                                cx,
                                            );
                                        })
                                        .child(icon(
                                            IconKind::Search,
                                            16.5,
                                            if chat_search_open {
                                                pal.accent_fg
                                            } else {
                                                pal.text2
                                            },
                                        )),
                                )
                                // 2. Icon 📞 Gọi / Tạo phòng gọi nhóm LINE
                                .child(
                                    div()
                                        .id("line-chat-call-btn")
                                        .size(px(32.0))
                                        .rounded(px(8.0))
                                        .flex()
                                        .items_center()
                                        .justify_center()
                                        .cursor_pointer()
                                        .hover(move |s| s.bg(pal.hover_subtle))
                                        .tooltip(|window, cx| {
                                            Tooltip::new("Tạo link gọi nhóm LINE").build(window, cx)
                                        })
                                        .on_click(move |_, _, cx| {
                                            cx.stop_propagation();
                                            line_actions::line_create_group_call_url(
                                                st_call.clone(),
                                                cx,
                                            );
                                        })
                                        .child(icon(IconKind::Phone, 16.5, pal.text2)),
                                )
                                // 3. Icon 📋 Mở Album ảnh phòng này
                                .child(
                                    div()
                                        .id("line-chat-album-btn")
                                        .size(px(32.0))
                                        .rounded(px(8.0))
                                        .flex()
                                        .items_center()
                                        .justify_center()
                                        .cursor_pointer()
                                        .hover(move |s| s.bg(pal.hover_subtle))
                                        .tooltip(|window, cx| {
                                            Tooltip::new("Album ảnh của phòng này").build(window, cx)
                                        })
                                        .on_click(move |_, _, cx| {
                                            cx.stop_propagation();
                                            line_actions::line_open_albums(
                                                st_chat_alb.clone(),
                                                false,
                                                cx,
                                            );
                                        })
                                        .child(icon(IconKind::Image, 16.5, pal.text2)),
                                )
                                // 4. Icon ⋮ Menu mở rộng chuẩn Ảnh 3 LINE PC (gộp toàn bộ tính năng phòng chat)
                                .child(
                                    div()
                                        .id("line-chat-more-btn")
                                        .size(px(32.0))
                                        .rounded(px(8.0))
                                        .flex()
                                        .items_center()
                                        .justify_center()
                                        .cursor_pointer()
                                        .hover(move |s| s.bg(pal.hover_subtle))
                                        .tooltip(|window, cx| {
                                            Tooltip::new("Menu phòng chat (Ảnh/Video, Tệp, Liên kết, Lưu hội thoại…)")
                                                .build(window, cx)
                                        })
                                        .on_mouse_down(MouseButton::Left, move |ev, _, cx| {
                                            cx.stop_propagation();
                                            let x = f32::from(ev.position.x) as f64;
                                            let y = f32::from(ev.position.y) as f64;
                                            st_hdr_menu.update(cx, |s, cx| {
                                                let was_open = s.line_header_menu.is_some();
                                                s.close_popovers();
                                                if !was_open {
                                                    s.line_header_menu = Some((x, y));
                                                }
                                                cx.notify();
                                            });
                                        })
                                        .child(icon(IconKind::MoreVert, 16.5, pal.text2)),
                                ),
                        ),
                )
                // Thanh tìm kiếm tin nhắn trong phòng chat (hiện ngay dưới Header khi bấm 🔍)
                .when(chat_search_open, |el| {
                    el.child(
                        div()
                            .px(px(14.0))
                            .py(px(7.0))
                            .bg(pal.surface)
                            .border_b_1()
                            .border_color(pal.border)
                            .flex()
                            .items_center()
                            .gap(px(8.0))
                            .child(icon(IconKind::Search, 14.5, pal.muted))
                            .child(div().flex_1().min_w_0().child(Input::new(&self.chat_search_input)))
                            .when(!chat_search_q.trim().is_empty(), |d| {
                                d.child(
                                    div()
                                        .text_size(px(11.5))
                                        .text_color(pal.muted)
                                        .child(format!("{search_cur_display}/{search_total}")),
                                )
                                .child(
                                    div()
                                        .id("line-cs-prev")
                                        .size(px(26.0))
                                        .rounded(px(6.0))
                                        .flex()
                                        .items_center()
                                        .justify_center()
                                        .cursor_pointer()
                                        .hover(move |s| s.bg(pal.hover_subtle))
                                        .on_click(move |_, _, cx| {
                                            cx.stop_propagation();
                                            if search_total > 0 {
                                                st_srch_prev.update(cx, |s, cx| {
                                                    s.line_chat_search_idx =
                                                        (s.line_chat_search_idx + 1) % search_total;
                                                    cx.notify();
                                                });
                                            }
                                        })
                                        .child(icon(IconKind::ChevronUp, 14.0, pal.text)),
                                )
                                .child(
                                    div()
                                        .id("line-cs-next")
                                        .size(px(26.0))
                                        .rounded(px(6.0))
                                        .flex()
                                        .items_center()
                                        .justify_center()
                                        .cursor_pointer()
                                        .hover(move |s| s.bg(pal.hover_subtle))
                                        .on_click(move |_, _, cx| {
                                            cx.stop_propagation();
                                            if search_total > 0 {
                                                st_srch_next.update(cx, |s, cx| {
                                                    s.line_chat_search_idx =
                                                        if s.line_chat_search_idx == 0 {
                                                            search_total - 1
                                                        } else {
                                                            s.line_chat_search_idx - 1
                                                        };
                                                    cx.notify();
                                                });
                                            }
                                        })
                                        .child(icon(IconKind::ChevronDown, 14.0, pal.text)),
                                )
                            })
                            .child(
                                div()
                                    .id("line-cs-close")
                                    .size(px(26.0))
                                    .rounded(px(6.0))
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .cursor_pointer()
                                    .hover(move |s| s.bg(pal.hover_subtle))
                                    .on_click(move |_, _, cx| {
                                        cx.stop_propagation();
                                        line_actions::line_toggle_chat_search(
                                            st_srch_cls.clone(),
                                            false,
                                            cx,
                                        );
                                    })
                                    .child(icon(IconKind::Close, 14.0, pal.muted)),
                            ),
                    )
                })
                .when(!announced_text.is_empty(), |el| {
                    el.child(
                        div()
                            .px(px(14.0))
                            .py(px(7.0))
                            .bg(hexa(pal.accent_rgb, 0.10))
                            .border_b_1()
                            .border_color(hexa(pal.accent_rgb, 0.30))
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap(px(8.0))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .text_size(px(12.0))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(pal.text)
                                    .truncate()
                                    .child(format!("📌 Thông báo ghim: {announced_text}")),
                            )
                            .child(
                                div()
                                    .id("line-unannounce-btn")
                                    .text_size(px(12.0))
                                    .text_color(pal.muted)
                                    .cursor_pointer()
                                    .on_click(move |_, _, cx| {
                                        cx.stop_propagation();
                                        line_actions::line_announce_message(
                                            st_unann.clone(),
                                            active_cid_ann.clone(),
                                            String::new(),
                                            String::new(),
                                            cx,
                                        );
                                    })
                                    .child("✕"),
                            ),
                    )
                })
                .when_some(call_link, |el, url| {
                    let u_open = url.clone();
                    let u_send = url.clone();
                    let st_send_call = self.store.clone();
                    let st_cls_call = self.store.clone();
                    el.child(
                        div()
                            .px(px(14.0))
                            .py(px(7.0))
                            .bg(pal.accent_soft)
                            .border_b_1()
                            .border_color(pal.accent_border)
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap(px(8.0))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .text_size(px(12.0))
                                    .text_color(pal.text)
                                    .truncate()
                                    .child(format!("📞 Link phòng gọi nhóm: {url}")),
                            )
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(px(6.0))
                                    .child(
                                        div()
                                            .id("line-call-open-btn")
                                            .px(px(9.0))
                                            .py(px(3.5))
                                            .rounded(px(6.0))
                                            .bg(pal.accent)
                                            .text_size(px(11.5))
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(pal.accent_ink)
                                            .cursor_pointer()
                                            .on_click(move |_, _, cx| {
                                                cx.stop_propagation();
                                                let _ = open::that(&u_open);
                                            })
                                            .child("Mở gọi ngay"),
                                    )
                                    .child(
                                        div()
                                            .id("line-call-send-btn")
                                            .px(px(9.0))
                                            .py(px(3.5))
                                            .rounded(px(6.0))
                                            .bg(pal.accent2)
                                            .text_size(px(11.5))
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(pal.accent_ink)
                                            .cursor_pointer()
                                            .on_click(move |_, _, cx| {
                                                cx.stop_propagation();
                                                line_actions::line_send_text(
                                                    st_send_call.clone(),
                                                    format!("📞 Tham gia phòng gọi nhóm LINE: {u_send}"),
                                                    cx,
                                                );
                                            })
                                            .child("Gửi vào chat"),
                                    )
                                    .child(
                                        div()
                                            .id("line-call-cls-btn")
                                            .text_size(px(12.0))
                                            .text_color(pal.muted)
                                            .cursor_pointer()
                                            .on_click(move |_, _, cx| {
                                                cx.stop_propagation();
                                                st_cls_call.update(cx, |s, cx| {
                                                    s.line_call_link = None;
                                                    cx.notify();
                                                });
                                            })
                                            .child("✕"),
                                    ),
                            ),
                    )
                })
                .child(msg_stage)
                .when_some(mention_popup, |el, pop| el.child(pop))
                .when_some(reply_to, |el, rmsg| {
                    el.child(
                        div()
                            .px(px(14.0))
                            .py(px(6.0))
                            .bg(pal.surface)
                            .border_t_1()
                            .border_color(pal.border)
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap(px(8.0))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .text_size(px(12.0))
                                    .text_color(pal.muted)
                                    .truncate()
                                    .child(format!("↩ Đang trả lời: {}", rmsg.text)),
                            )
                            .child(
                                div()
                                    .id("line-reply-clear")
                                    .text_size(px(12.0))
                                    .text_color(pal.muted)
                                    .cursor_pointer()
                                    .on_click(move |_, _, cx| {
                                        cx.stop_propagation();
                                        line_actions::line_set_reply(st_clr_rep.clone(), None, cx);
                                    })
                                    .child("✕"),
                            ),
                    )
                })
                // Các popup nổi ngay trên thanh Composer (Đính kèm / Chụp màn hình / Emoji nhanh — không bao giờ mở chồng nhau)
                .when(attach_menu_open, |el| {
                    el.child(
                        div()
                            .id("line-attach-popup")
                            .absolute()
                            .left(px(12.0))
                            .bottom(px(50.0))
                            .w(px(206.0))
                            .p(px(6.0))
                            .rounded(px(12.0))
                            .bg(pal.glass)
                            .border_1()
                            .border_color(pal.border_strong)
                            .shadow_lg()
                            .occlude()
                            .flex()
                            .flex_col()
                            .gap(px(2.0))
                            .child(
                                div()
                                    .id("line-att-img")
                                    .px(px(10.0))
                                    .py(px(7.0))
                                    .rounded(px(8.0))
                                    .flex()
                                    .items_center()
                                    .gap(px(9.0))
                                    .cursor_pointer()
                                    .hover(move |s| s.bg(pal.surface3))
                                    .on_click(move |_, _, cx| {
                                        cx.stop_propagation();
                                        st_pick_img.update(cx, |s, _| s.line_attach_menu_open = false);
                                        line_actions::line_pick_and_send_image(
                                            st_pick_img.clone(),
                                            cx,
                                        );
                                    })
                                    .child(icon(IconKind::Image, 15.0, pal.accent_fg))
                                    .child(div().text_size(px(12.5)).text_color(pal.text).child("Gửi Hình ảnh")),
                            )
                            .child(
                                div()
                                    .id("line-att-vid")
                                    .px(px(10.0))
                                    .py(px(7.0))
                                    .rounded(px(8.0))
                                    .flex()
                                    .items_center()
                                    .gap(px(9.0))
                                    .cursor_pointer()
                                    .hover(move |s| s.bg(pal.surface3))
                                    .on_click(move |_, _, cx| {
                                        cx.stop_propagation();
                                        st_pick_vid.update(cx, |s, _| s.line_attach_menu_open = false);
                                        line_actions::line_pick_and_send_file_or_video(
                                            st_pick_vid.clone(),
                                            true,
                                            cx,
                                        );
                                    })
                                    .child(icon(IconKind::Video, 15.0, pal.accent_fg))
                                    .child(div().text_size(px(12.5)).text_color(pal.text).child("Gửi Video (.mp4)")),
                            )
                            .child(
                                div()
                                    .id("line-att-file")
                                    .px(px(10.0))
                                    .py(px(7.0))
                                    .rounded(px(8.0))
                                    .flex()
                                    .items_center()
                                    .gap(px(9.0))
                                    .cursor_pointer()
                                    .hover(move |s| s.bg(pal.surface3))
                                    .on_click(move |_, _, cx| {
                                        cx.stop_propagation();
                                        st_pick_file.update(cx, |s, _| s.line_attach_menu_open = false);
                                        line_actions::line_pick_and_send_file_or_video(
                                            st_pick_file.clone(),
                                            false,
                                            cx,
                                        );
                                    })
                                    .child(icon(IconKind::Paperclip, 15.0, pal.muted))
                                    .child(div().text_size(px(12.5)).text_color(pal.text).child("Gửi Tệp đính kèm")),
                            ),
                    )
                })
                .when(capture_menu_open, |el| {
                    use crate::system::screenshot::CaptureMode;
                    let hide_win = self.screenshot_hide_window;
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
                            .rounded(px(7.0))
                            .bg(if selected {
                                pal.accent_soft
                            } else {
                                gpui::transparent_black()
                            })
                            .text_size(px(11.5))
                            .font_weight(if selected {
                                FontWeight::SEMIBOLD
                            } else {
                                FontWeight::MEDIUM
                            })
                            .text_color(if selected { pal.accent_fg } else { pal.muted })
                            .flex()
                            .items_center()
                            .justify_center()
                            .cursor_pointer()
                            .hover(move |s| {
                                s.bg(if selected {
                                    pal.accent_soft
                                } else {
                                    pal.hover_subtle
                                })
                            })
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
                                .text_color(pal.text)
                                .truncate()
                                .child(title),
                        );
                        if let Some(sub) = subtitle {
                            col = col.child(
                                div()
                                    .text_size(px(10.5))
                                    .text_color(pal.muted)
                                    .truncate()
                                    .child(sub),
                            );
                        }
                        div()
                            .id(id)
                            .px(px(9.0))
                            .py(px(7.0))
                            .rounded(px(8.0))
                            .flex()
                            .items_center()
                            .gap(px(9.0))
                            .cursor_pointer()
                            .hover(move |s| s.bg(pal.surface3))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                cx.stop_propagation();
                                let hide = this.screenshot_hide_window;
                                line_actions::line_capture_screenshot(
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
                                    .rounded(px(7.0))
                                    .bg(pal.accent_soft)
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .child(icon(kind, 14.5, pal.accent_fg)),
                            )
                            .child(col)
                            .into_any_element()
                    };
                    let mut pop = div()
                        .id("line-capture-popup")
                        .absolute()
                        .left(px(78.0))
                        .bottom(px(50.0))
                        .w(px(264.0))
                        .p(px(6.0))
                        .rounded(px(12.0))
                        .bg(pal.glass)
                        .border_1()
                        .border_color(pal.border_strong)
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
                                .rounded(px(9.0))
                                .bg(pal.hover_subtle)
                                .child(mode_pill("line-cap-mode-hide", "Ẩn DPChat", hide_win, true, cx))
                                .child(mode_pill("line-cap-mode-show", "Kèm DPChat", !hide_win, false, cx)),
                        )
                        .child(div().h(px(1.0)).mx(px(4.0)).my(px(2.0)).bg(pal.line_soft))
                        .child(make_cap_action(
                            SharedString::from("line-cap-region"),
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
                            SharedString::from("line-cap-full-single"),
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
                                SharedString::from(format!("line-cap-mon-{}", m.index)),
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
                            SharedString::from("line-cap-all-mons"),
                            IconKind::Maximize,
                            "Chụp tất cả màn hình".into(),
                            Some(format!("Gộp {} màn hình", self.screenshot_monitors.len())),
                            CaptureMode::AllMonitors,
                            cx,
                        ));
                    }
                    el.child(pop)
                })
                .when(emoji_open, |el| {
                    let quick_emojis = [
                        "😀", "😄", "😂", "🤣", "😊", "😍", "🥰", "😘", "😎", "🤔", "😮", "😢",
                        "😭", "😡", "👍", "👎", "👏", "🙏", "🤝", "💪", "👌", "✌️", "❤️", "🧡",
                        "💛", "💚", "💙", "🔥", "⭐", "🎉", "💯", "✅", "❌", "⚠️", "📌", "📞",
                    ];
                    let tabs: &[&str] = &[
                        "Emoji",
                        "Gần đây",
                        "Moon",
                        "Brown",
                        "Sally",
                        "James",
                    ];
                    let cur_tab = self.emoji_tab.min(tabs.len() - 1);
                    let mut tab_bar = div()
                        .w_full()
                        .pb(px(6.0))
                        .border_b_1()
                        .border_color(pal.border)
                        .flex()
                        .items_center()
                        .gap(px(3.0));
                    for (ti, tname) in tabs.iter().enumerate() {
                        let active = ti == cur_tab;
                        let st_tab = self.store.clone();
                        tab_bar = tab_bar.child(
                            div()
                                .id(SharedString::from(format!("line-emo-tab-{ti}")))
                                .px(px(7.0))
                                .py(px(3.5))
                                .rounded(px(6.0))
                                .bg(if active {
                                    hexa(pal.accent_rgb, 0.18)
                                } else {
                                    gpui::transparent_black()
                                })
                                .text_size(px(11.0))
                                .font_weight(if active {
                                    FontWeight::SEMIBOLD
                                } else {
                                    FontWeight::NORMAL
                                })
                                .text_color(if active {
                                    pal.accent_fg
                                } else {
                                    pal.muted
                                })
                                .cursor_pointer()
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    cx.stop_propagation();
                                    this.emoji_tab = ti;
                                    if ti >= 1 {
                                        line_actions::line_load_sticker_picker(
                                            st_tab.clone(),
                                            ti,
                                            cx,
                                        );
                                    }
                                    cx.notify();
                                }))
                                .child(*tname),
                        );
                    }

                    let body_grid: AnyElement = if cur_tab == 0 {
                        let mut g = div()
                            .w_full()
                            .pt(px(6.0))
                            .flex()
                            .flex_wrap()
                            .gap(px(4.0));
                        for (ei, em) in quick_emojis.iter().enumerate() {
                            let em_s = (*em).to_string();
                            g = g.child(
                                div()
                                    .id(SharedString::from(format!("line-emo-{ei}")))
                                    .size(px(32.0))
                                    .rounded(px(7.0))
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .text_size(px(18.0))
                                    .cursor_pointer()
                                    .hover(move |s| s.bg(pal.surface3))
                                    .on_click(cx.listener(move |this, _, window, cx| {
                                        cx.stop_propagation();
                                        this.append_to_draft(&em_s, window, cx);
                                    }))
                                    .child(*em),
                            );
                        }
                        g.into_any_element()
                    } else {
                        let stk_list: Vec<(String, String, String)> = if cur_tab == 1 {
                            recent_stickers
                                .iter()
                                .map(|s| {
                                    (s.pkg_id.clone(), s.stk_id.clone(), s.stk_ver.clone())
                                })
                                .collect()
                        } else if let Some(pack) =
                            line_app::DEFAULT_LINE_STICKER_PACKS.get(cur_tab - 2)
                        {
                            pack.stk_ids
                                .iter()
                                .map(|sid| {
                                    (
                                        pack.pkg_id.to_string(),
                                        (*sid).to_string(),
                                        pack.stk_ver.to_string(),
                                    )
                                })
                                .collect()
                        } else {
                            Vec::new()
                        };
                        if stk_list.is_empty() {
                            div()
                                .w_full()
                                .py(px(28.0))
                                .flex()
                                .items_center()
                                .justify_center()
                                .text_size(px(12.0))
                                .text_color(pal.muted)
                                .child("Chưa có Sticker dùng gần đây — chọn tab Moon/Brown để gửi ngay!")
                                .into_any_element()
                        } else {
                            let mut sg = div()
                                .id("line-stk-grid-scroll")
                                .w_full()
                                .max_h(px(238.0))
                                .pt(px(6.0))
                                .overflow_y_scroll()
                                .flex()
                                .flex_wrap()
                                .gap(px(6.0));
                            for (si, (pkg_id, stk_id, stk_ver)) in stk_list.into_iter().enumerate()
                            {
                                let st_send_stk = self.store.clone();
                                let p_opt = sticker_thumbs.get(&stk_id);
                                let thumb_el: AnyElement = if let Some(path) = p_opt {
                                    let p_str = path.to_string_lossy();
                                    if let Some(arc_img) =
                                        crate::ui::common::request_image_for_store(
                                            &self.store,
                                            &p_str,
                                            96,
                                            0,
                                            cx,
                                        )
                                    {
                                        img(ImageSource::Render(arc_img))
                                            .size(px(54.0))
                                            .object_fit(ObjectFit::Contain)
                                            .into_any_element()
                                    } else {
                                        div()
                                            .text_size(px(10.5))
                                            .text_color(pal.muted)
                                            .child("…")
                                            .into_any_element()
                                    }
                                } else {
                                    div()
                                        .text_size(px(10.5))
                                        .text_color(pal.muted)
                                        .child(format!("#{stk_id}"))
                                        .into_any_element()
                                };
                                sg = sg.child(
                                    div()
                                        .id(SharedString::from(format!("line-stk-{cur_tab}-{si}")))
                                        .size(px(60.0))
                                        .rounded(px(8.0))
                                        .hover(move |s| s.bg(pal.surface3))
                                        .cursor_pointer()
                                        .flex()
                                        .items_center()
                                        .justify_center()
                                        .on_click(move |_, _, cx| {
                                            cx.stop_propagation();
                                            line_actions::line_send_sticker(
                                                st_send_stk.clone(),
                                                pkg_id.clone(),
                                                stk_id.clone(),
                                                stk_ver.clone(),
                                                cx,
                                            );
                                        })
                                        .child(thumb_el),
                                );
                            }
                            sg.into_any_element()
                        }
                    };

                    el.child(
                        div()
                            .id("line-emoji-popup")
                            .absolute()
                            .right(px(14.0))
                            .bottom(px(50.0))
                            .w(px(352.0))
                            .p(px(9.0))
                            .rounded(px(12.0))
                            .bg(pal.glass)
                            .border_1()
                            .border_color(pal.border_strong)
                            .shadow_lg()
                            .occlude()
                            .flex()
                            .flex_col()
                            .child(tab_bar)
                            .child(body_grid),
                    )
                })
                // Composer 2 tầng thoáng rộng chuẩn Ảnh 1 & Ảnh 2 LINE PC
                .child(
                    div()
                        .px(px(14.0))
                        .pt(px(8.0))
                        .pb(px(8.0))
                        .bg(pal.surface)
                        .border_t_1()
                        .border_color(pal.border)
                        .flex()
                        .flex_col()
                        .gap(px(6.0))
                        .when_some(
                            {
                                let s = self.store.read(cx);
                                if s.voice_rec_target
                                    == Some(crate::system::voice_recorder::VoiceTarget::Line)
                                {
                                    Some(s.voice_rec_sending)
                                } else {
                                    None
                                }
                            },
                            |el, line_rec_sending| {
                                let rsnap = crate::system::voice_recorder::snapshot();
                                let st_rc = self.store.clone();
                                let st_rs = self.store.clone();
                                el.child(crate::ui::common::render_voice_recorder_bar(
                                    "line",
                                    pal,
                                    pal.accent_rgb,
                                    &rsnap,
                                    line_rec_sending,
                                    move |cx| crate::app::cancel_voice_recording(st_rc.clone(), cx),
                                    move |cx| {
                                        line_actions::line_finish_and_send_voice(st_rs.clone(), cx)
                                    },
                                ))
                            },
                        )
                        // Popup Tin nhắn nhanh (`/phím_tắt`) dùng chung cho LINE
                        .when_some(
                            {
                                let d = self.draft_input.read(cx).value().to_string();
                                crate::app::quick_replies::leading_slash_query(&d).and_then(|q| {
                                    let list = self.store.read(cx).quick_replies.clone();
                                    let hits: Vec<crate::app::quick_replies::QuickReplyItem> =
                                        crate::app::quick_replies::filter_quick_replies(&list, q)
                                            .into_iter()
                                            .cloned()
                                            .collect();
                                    (!hits.is_empty()).then_some(hits)
                                })
                            },
                            |el, hits| {
                                let mut qbox = div()
                                    .id("line-quick-reply-popup")
                                    .w_full()
                                    .p(px(6.0))
                                    .rounded(px(10.0))
                                    .bg(pal.surface2)
                                    .border_1()
                                    .border_color(pal.border_strong)
                                    .flex()
                                    .flex_col()
                                    .gap(px(2.0))
                                    .child(
                                        div()
                                            .px(px(6.0))
                                            .py(px(2.0))
                                            .text_size(px(10.5))
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(pal.muted)
                                            .child("Tin nhắn nhanh (/phím_tắt) — nhấn để chèn"),
                                    );
                                for (qi, item) in hits.into_iter().enumerate() {
                                    let body = item.content.clone();
                                    let inp_line = self.draft_input.clone();
                                    qbox = qbox.child(
                                        div()
                                            .id(SharedString::from(format!("line-qr-sug-{qi}")))
                                            .px(px(8.0))
                                            .py(px(5.5))
                                            .rounded(px(7.0))
                                            .hover(move |s| s.bg(pal.hover_subtle))
                                            .cursor_pointer()
                                            .flex()
                                            .items_center()
                                            .gap(px(8.0))
                                            .on_click(cx.listener(move |_, _, window, cx| {
                                                cx.stop_propagation();
                                                let expanded =
                                                    crate::app::quick_replies::expand_variables(
                                                        &body,
                                                    );
                                                inp_line.update(cx, |i, cx| {
                                                    i.set_value(expanded, window, cx);
                                                    i.focus(window, cx);
                                                });
                                            }))
                                            .child(
                                                div()
                                                    .px(px(6.0))
                                                    .py(px(1.5))
                                                    .rounded(px(5.0))
                                                    .bg(hexa(pal.accent_rgb, 0.16))
                                                    .text_size(px(11.0))
                                                    .font_weight(FontWeight::BOLD)
                                                    .text_color(pal.accent_fg)
                                                    .child(format!("/{}", item.shortcut)),
                                            )
                                            .child(
                                                div()
                                                    .text_size(px(12.0))
                                                    .font_weight(FontWeight::SEMIBOLD)
                                                    .text_color(pal.text)
                                                    .child(item.title),
                                            )
                                            .child(
                                                div()
                                                    .flex_1()
                                                    .min_w_0()
                                                    .text_size(px(11.5))
                                                    .text_color(pal.muted)
                                                    .truncate()
                                                    .child(item.content),
                                            ),
                                    );
                                }
                                el.child(qbox)
                            },
                        )
                        .when(!pending_attachments.is_empty(), |el| {
                            let st_rm = self.store.clone();
                            let st_clr = self.store.clone();
                            el.child(
                                div()
                                    .w_full()
                                    .rounded(px(10.0))
                                    .overflow_hidden()
                                    .border_1()
                                    .border_color(pal.border)
                                    .child(crate::ui::common::render_pending_attachments_strip(
                                        "line",
                                        &self.store,
                                        &pending_attachments,
                                        pal,
                                        move |path, cx| {
                                            line_actions::line_remove_pending_attachment(
                                                st_rm.clone(),
                                                &path,
                                                cx,
                                            );
                                        },
                                        move |cx| {
                                            line_actions::line_clear_pending_attachments(
                                                st_clr.clone(),
                                                cx,
                                            );
                                        },
                                        cx,
                                    )),
                            )
                        })
                        // Tầng 1: Ô nhập văn bản rộng rãi nhiều dòng (Shift+Enter xuống dòng, Enter gửi, Ctrl+V dán ảnh/video/tệp)
                        .child({
                            let st_line_ta_paste = self.store.clone();
                            div()
                                .w_full()
                                .on_key_down(cx.listener(|this, ev: &gpui::KeyDownEvent, window, cx| {
                                    let ctrl = ev.keystroke.modifiers.control
                                        || ev.keystroke.modifiers.platform;
                                    let key = ev.keystroke.key.as_str();
                                    if ctrl
                                        && key.eq_ignore_ascii_case("v")
                                        && line_actions::line_try_paste_clipboard_image(
                                            this.store.clone(),
                                            cx,
                                        )
                                    {
                                        cx.stop_propagation();
                                        return;
                                    }
                                    if !matches!(key, "up" | "down" | "tab" | "escape") {
                                        return;
                                    }
                                    let draft = this.draft_input.read(cx).value().to_string();
                                    let (is_g, mems, conv) = {
                                        let s = this.store.read(cx);
                                        let c = s
                                            .line_active_chat
                                            .as_ref()
                                            .and_then(|cid| {
                                                s.line_conversations.iter().find(|x| &x.id == cid)
                                            })
                                            .cloned();
                                        let g = c.as_ref().map(|x| x.is_group).unwrap_or(false);
                                        (g, s.line_group_members.clone(), c)
                                    };
                                    let Some((at_byte, _q, include_all, list)) = this
                                        .compute_mention_candidates(&draft, is_g, &mems, conv.as_ref())
                                    else {
                                        return;
                                    };
                                    let total = usize::from(include_all) + list.len();
                                    if total == 0 {
                                        return;
                                    }
                                    match key {
                                        "up" => {
                                            cx.stop_propagation();
                                            this.mention_sel_idx = if this.mention_sel_idx == 0 {
                                                total - 1
                                            } else {
                                                this.mention_sel_idx - 1
                                            };
                                            cx.notify();
                                        }
                                        "down" => {
                                            cx.stop_propagation();
                                            this.mention_sel_idx = (this.mention_sel_idx + 1) % total;
                                            cx.notify();
                                        }
                                        "tab" => {
                                            cx.stop_propagation();
                                            let _ = this.try_accept_active_mention(window, cx);
                                        }
                                        "escape" => {
                                            cx.stop_propagation();
                                            this.mention_dismissed_at = Some(at_byte);
                                            cx.notify();
                                        }
                                        _ => {}
                                    }
                                }))
                                .child(Textarea::new(&self.draft_input).on_paste(
                                    move |clipboard, _window, cx| {
                                        let mut ext_paths: Vec<std::path::PathBuf> = Vec::new();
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
                                            line_actions::line_queue_pending_files(
                                                st_line_ta_paste.clone(),
                                                ext_paths,
                                                cx,
                                            );
                                            return true;
                                        }
                                        let plain_opt =
                                            clipboard.text().filter(|t| !t.is_empty());
                                        if has_image || plain_opt.is_none() {
                                            line_actions::line_paste_clipboard_media(
                                                st_line_ta_paste.clone(),
                                                cx,
                                            );
                                            return true;
                                        }
                                        false
                                    },
                                ))
                        })
                        // Tầng 2: Dải công cụ tối giản chuẩn LINE PC (Trái: 📎 · 🔖 · ✂️ · @ | Phải: 😊 · Gửi)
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
                                        .items_center()
                                        .gap(px(4.0))
                                        // 📎 Đính kèm (Ảnh / Video / Tệp)
                                        .child(
                                            div()
                                                .id("line-btn-attach-menu")
                                                .size(px(30.0))
                                                .rounded(px(8.0))
                                                .bg(if attach_menu_open {
                                                    hexa(pal.accent_rgb, 0.16)
                                                } else {
                                                    gpui::transparent_black()
                                                })
                                                .flex()
                                                .items_center()
                                                .justify_center()
                                                .cursor_pointer()
                                                .hover(move |s| s.bg(pal.hover_subtle))
                                                .tooltip(|window, cx| {
                                                    Tooltip::new("Đính kèm Ảnh / Video / Tệp").build(window, cx)
                                                })
                                                .on_click(move |_, _, cx| {
                                                    cx.stop_propagation();
                                                    st_att_tog.update(cx, |s, cx| {
                                                        let next = !s.line_attach_menu_open;
                                                        s.close_popovers();
                                                        s.line_attach_menu_open = next;
                                                        cx.notify();
                                                    });
                                                })
                                                .child(icon(
                                                    IconKind::Paperclip,
                                                    16.5,
                                                    if attach_menu_open {
                                                        pal.accent_fg
                                                    } else {
                                                        pal.muted
                                                    },
                                                )),
                                        )
                                        // 🔖 Mở nhanh Keep Memo
                                        .child(
                                            div()
                                                .id("line-btn-keep-memo")
                                                .size(px(30.0))
                                                .rounded(px(8.0))
                                                .flex()
                                                .items_center()
                                                .justify_center()
                                                .cursor_pointer()
                                                .hover(move |s| s.bg(pal.hover_subtle))
                                                .tooltip(|window, cx| {
                                                    Tooltip::new("Mở Keep Memo cá nhân").build(window, cx)
                                                })
                                                .on_click(move |_, _, cx| {
                                                    cx.stop_propagation();
                                                    line_actions::line_open_keep_memo(
                                                        st_km_comp.clone(),
                                                        cx,
                                                    );
                                                })
                                                .child(icon(IconKind::Cloud, 16.5, pal.muted)),
                                        )
                                        // ✂️ Chụp màn hình (2 chế độ: ẩn / giữ cửa sổ DPChat)
                                        .child(
                                            div()
                                                .id("line-btn-screenshot")
                                                .size(px(30.0))
                                                .rounded(px(8.0))
                                                .bg(if capture_menu_open {
                                                    hexa(pal.accent_rgb, 0.16)
                                                } else {
                                                    gpui::transparent_black()
                                                })
                                                .flex()
                                                .items_center()
                                                .justify_center()
                                                .cursor_pointer()
                                                .hover(move |s| s.bg(pal.hover_subtle))
                                                .tooltip(|window, cx| {
                                                    Tooltip::new("Chụp / cắt màn hình gửi vào chat").build(window, cx)
                                                })
                                                .on_click(cx.listener(move |this, _, _, cx| {
                                                    cx.stop_propagation();
                                                    let opened = st_cap_tog.update(cx, |s, cx| {
                                                        let next = !s.line_capture_menu_open;
                                                        s.close_popovers();
                                                        s.line_capture_menu_open = next;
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
                                                    if capture_menu_open {
                                                        pal.accent_fg
                                                    } else {
                                                        pal.muted
                                                    },
                                                )),
                                        )
                                        // @ Tag tên thành viên / @Tất cả
                                        .child(
                                            div()
                                                .id("line-btn-mention-at")
                                                .size(px(30.0))
                                                .rounded(px(8.0))
                                                .flex()
                                                .items_center()
                                                .justify_center()
                                                .text_size(px(14.5))
                                                .font_weight(FontWeight::BOLD)
                                                .text_color(pal.muted)
                                                .cursor_pointer()
                                                .hover(move |s| s.bg(pal.hover_subtle))
                                                .tooltip(|window, cx| {
                                                    Tooltip::new("Tag tên thành viên hoặc @Tất cả")
                                                        .build(window, cx)
                                                })
                                                .on_click(cx.listener(|this, _, window, cx| {
                                                    cx.stop_propagation();
                                                    let cur = this.draft_input.read(cx).value().to_string();
                                                    let next = if cur.is_empty() || cur.ends_with(' ') || cur.ends_with('\n') {
                                                        format!("{cur}@")
                                                    } else {
                                                        format!("{cur} @")
                                                    };
                                                    this.mention_dismissed_at = None;
                                                    this.mention_sel_idx = 0;
                                                    this.draft_input.update(cx, |i, cx| {
                                                        i.set_value(next, window, cx);
                                                        i.focus(window, cx);
                                                    });
                                                    cx.notify();
                                                }))
                                                .child("@"),
                                        ),
                                )
                                .child(
                                    div()
                                        .flex()
                                        .items_center()
                                        .gap(px(6.0))
                                        // ⏰ Hẹn giờ gửi tin LINE (hỗ trợ Trạm NUC 24/7)
                                        .child({
                                            let st_sched_line = self.store.clone();
                                            let inp_sched_line = self.draft_input.clone();
                                            div()
                                                .id("line-btn-schedule")
                                                .size(px(30.0))
                                                .rounded(px(8.0))
                                                .flex()
                                                .items_center()
                                                .justify_center()
                                                .cursor_pointer()
                                                .hover(move |s| s.bg(pal.hover_subtle))
                                                .tooltip(|window, cx| {
                                                    Tooltip::new(
                                                        "Hẹn giờ gửi tin LINE (hỗ trợ Trạm NUC 24/7)",
                                                    )
                                                    .build(window, cx)
                                                })
                                                .on_click(move |_, _, cx| {
                                                    cx.stop_propagation();
                                                    let draft = inp_sched_line
                                                        .read(cx)
                                                        .value()
                                                        .to_string();
                                                    let (cid_opt, cname) = {
                                                        let s = st_sched_line.read(cx);
                                                        let cid = s.line_active_chat.clone();
                                                        let nm = cid
                                                            .as_ref()
                                                            .and_then(|id| {
                                                                s.line_conversations
                                                                    .iter()
                                                                    .find(|c| &c.id == id)
                                                            })
                                                            .map(|c| c.name.clone())
                                                            .unwrap_or_else(|| "LINE".to_string());
                                                        (cid, nm)
                                                    };
                                                    if let Some(cid) = cid_opt {
                                                        crate::app::scheduler::open_schedule_modal(
                                                            st_sched_line.clone(),
                                                            "line",
                                                            cid,
                                                            cname,
                                                            draft,
                                                            cx,
                                                        );
                                                    }
                                                })
                                                .child(icon(IconKind::Clock, 16.0, pal.muted))
                                        })
                                        // 🎙 Ghi âm tin nhắn thoại LINE
                                        .child({
                                            let line_rec_on = self.store.read(cx).voice_rec_target
                                                == Some(crate::system::voice_recorder::VoiceTarget::Line);
                                            let st_mic_line = self.store.clone();
                                            div()
                                                .id("line-btn-mic")
                                                .size(px(30.0))
                                                .rounded(px(8.0))
                                                .bg(if line_rec_on {
                                                    hexa(0xEF4444, 0.18)
                                                } else {
                                                    gpui::transparent_black()
                                                })
                                                .flex()
                                                .items_center()
                                                .justify_center()
                                                .cursor_pointer()
                                                .hover(move |s| s.bg(pal.hover_subtle))
                                                .tooltip(move |window, cx| {
                                                    Tooltip::new(if line_rec_on {
                                                        "Đang ghi âm — bấm để dừng và gửi"
                                                    } else {
                                                        "Ghi âm tin nhắn thoại LINE (E2EE)"
                                                    })
                                                    .build(window, cx)
                                                })
                                                .on_click(move |_, _, cx| {
                                                    cx.stop_propagation();
                                                    if line_rec_on {
                                                        line_actions::line_finish_and_send_voice(
                                                            st_mic_line.clone(),
                                                            cx,
                                                        );
                                                    } else {
                                                        crate::app::start_voice_recording_with_ticker(
                                                            st_mic_line.clone(),
                                                            crate::system::voice_recorder::VoiceTarget::Line,
                                                            cx,
                                                        );
                                                    }
                                                })
                                                .child(icon(
                                                    IconKind::Mic,
                                                    16.5,
                                                    if line_rec_on {
                                                        hex(0xEF4444)
                                                    } else {
                                                        pal.muted
                                                    },
                                                ))
                                        })
                                        // 😊 Bảng chọn Emoji nhanh
                                        .child(
                                            div()
                                                .id("line-btn-emoji")
                                                .size(px(30.0))
                                                .rounded(px(8.0))
                                                .bg(if emoji_open {
                                                    hexa(pal.accent_rgb, 0.16)
                                                } else {
                                                    gpui::transparent_black()
                                                })
                                                .flex()
                                                .items_center()
                                                .justify_center()
                                                .cursor_pointer()
                                                .hover(move |s| s.bg(pal.hover_subtle))
                                                .tooltip(|window, cx| {
                                                    Tooltip::new("Chèn biểu tượng cảm xúc & Sticker LINE")
                                                        .build(window, cx)
                                                })
                                                .on_click(cx.listener(move |this, _, _, cx| {
                                                    cx.stop_propagation();
                                                    let cur_tab = this.emoji_tab;
                                                    let opened = st_emo_tog.update(cx, |s, cx| {
                                                        let next = !s.line_emoji_open;
                                                        s.close_popovers();
                                                        s.line_emoji_open = next;
                                                        cx.notify();
                                                        next
                                                    });
                                                    if opened && cur_tab >= 1 {
                                                        line_actions::line_load_sticker_picker(
                                                            st_emo_tog.clone(),
                                                            cur_tab,
                                                            cx,
                                                        );
                                                    }
                                                }))
                                                .child(icon(
                                                    IconKind::Smile,
                                                    17.0,
                                                    if emoji_open {
                                                        pal.accent_fg
                                                    } else {
                                                        pal.muted
                                                    },
                                                )),
                                        )
                                        // Nút Gửi gọn đẹp
                                        .child(
                                            div()
                                                .id("line-btn-send")
                                                .px(px(14.0))
                                                .py(px(6.0))
                                                .rounded(px(8.0))
                                                .bg(pal.accent)
                                                .flex()
                                                .items_center()
                                                .gap(px(5.0))
                                                .text_size(px(12.5))
                                                .font_weight(FontWeight::SEMIBOLD)
                                                .text_color(pal.accent_ink)
                                                .cursor_pointer()
                                                .hover(|s| s.opacity(0.9))
                                                .on_click(cx.listener(|this, _, window, cx| {
                                                    cx.stop_propagation();
                                                    this.send_current_draft(window, cx);
                                                }))
                                                .child(icon(IconKind::Send, 13.5, pal.accent_ink))
                                                .child("Gửi"),
                                        ),
                                ),
                        ),
                )
                .into_any_element()
        };

        let st_fwd_close = self.store.clone();
        div()
            .relative()
            .flex_1()
            .h_full()
            .flex()
            .flex_row()
            .overflow_hidden()
            .child(left_pane)
            .child(right_pane)
            .when_some(right_drawer, |el, d| el.child(d))
            .when_some(forward_msg, |el, fmsg| {
                let mut flist = div()
                    .id("line-fwd-list")
                    .max_h(px(340.0))
                    .overflow_y_scroll()
                    .flex()
                    .flex_col()
                    .gap(px(5.0));
                for (fidx, fc) in convs.iter().enumerate() {
                    let st_cf = self.store.clone();
                    let fcid = fc.id.clone();
                    let fav = media_thumbs.get(&format!("av:{}", fc.id));
                    flist = flist.child(
                        div()
                            .id(SharedString::from(format!("line-fwd-c-{fidx}")))
                            .px(px(10.0))
                            .py(px(8.0))
                            .rounded(px(8.0))
                            .bg(pal.chat_bg)
                            .flex()
                            .items_center()
                            .gap(px(9.0))
                            .cursor_pointer()
                            .hover(move |s| s.bg(pal.hover_subtle))
                            .on_click(move |_, _, cx| {
                                cx.stop_propagation();
                                line_actions::line_confirm_forward(
                                    st_cf.clone(),
                                    fcid.clone(),
                                    cx,
                                );
                            })
                            .child(render_line_avatar(
                                &self.store,
                                fav,
                                &fc.name,
                                26.0,
                                fc.is_group,
                                pal.chat_bg,
                                pal,
                                cx,
                            ))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .text_size(px(13.0))
                                    .text_color(pal.text)
                                    .truncate()
                                    .child(fc.name.clone()),
                            ),
                    );
                }
                el.child(
                    div()
                        .id("line-fwd-backdrop")
                        .absolute()
                        .inset_0()
                        .bg(hexa(0x000000, 0.45))
                        .flex()
                        .items_center()
                        .justify_center()
                        .child(
                            div()
                                .w(px(380.0))
                                .p(px(16.0))
                                .rounded(px(12.0))
                                .bg(pal.surface)
                                .border_1()
                                .border_color(pal.border)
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
                                                .text_color(pal.text)
                                                .child("Chuyển tiếp tin nhắn LINE"),
                                        )
                                        .child(
                                            div()
                                                .id("line-fwd-close")
                                                .cursor_pointer()
                                                .on_click(move |_, _, cx| {
                                                    cx.stop_propagation();
                                                    line_actions::line_open_forward(
                                                        st_fwd_close.clone(),
                                                        None,
                                                        cx,
                                                    );
                                                })
                                                .child(icon(IconKind::Close, 15.0, pal.muted)),
                                        ),
                                )
                                .child(
                                    div()
                                        .text_size(px(12.0))
                                        .text_color(pal.muted)
                                        .truncate()
                                        .child(fmsg.text),
                                )
                                .child(flist),
                        ),
                )
            })
            .when(new_chat_open, |el| {
                let st_nc_cls = self.store.clone();
                let st_nc_bg = self.store.clone();
                let st_nc_km = self.store.clone();
                let grp_mode = self.new_chat_mode == 1;
                let mut nlist = div()
                    .id("line-newchat-list")
                    .max_h(px(300.0))
                    .overflow_y_scroll()
                    .flex()
                    .flex_col()
                    .gap(px(5.0));
                if !grp_mode {
                    nlist = nlist.child(
                        div()
                            .id("line-nc-keep-memo")
                            .px(px(10.0))
                            .py(px(8.0))
                            .rounded(px(8.0))
                            .bg(hexa(pal.accent_rgb, 0.12))
                            .flex()
                            .items_center()
                            .gap(px(9.0))
                            .cursor_pointer()
                            .hover(move |s| s.bg(pal.hover_subtle))
                            .on_click(move |_, _, cx| {
                                cx.stop_propagation();
                                line_actions::line_open_keep_memo(st_nc_km.clone(), cx);
                            })
                            .child(
                                div()
                                    .size(px(28.0))
                                    .rounded_full()
                                    .bg(pal.accent)
                                    .flex_shrink_0()
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .child(icon(IconKind::Cloud, 14.0, pal.accent_ink)),
                            )
                            .child(
                                div()
                                    .text_size(px(13.0))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(pal.text)
                                    .child("Keep Memo (Ghi chú cá nhân)"),
                            ),
                    );
                }
                for (ci, ct) in contacts.iter().enumerate() {
                    let st_open = self.store.clone();
                    let ct_c = ct.clone();
                    let cav = media_thumbs.get(&format!("av:{}", ct.mid));
                    let is_sel = self.selected_group_mids.contains(&ct.mid);
                    let mid_tog = ct.mid.clone();
                    nlist = nlist.child(
                        div()
                            .id(SharedString::from(format!("line-nc-ct-{ci}")))
                            .px(px(10.0))
                            .py(px(7.0))
                            .rounded(px(8.0))
                            .bg(if grp_mode && is_sel {
                                hexa(pal.accent_rgb, 0.16)
                            } else {
                                pal.chat_bg
                            })
                            .flex()
                            .items_center()
                            .gap(px(9.0))
                            .cursor_pointer()
                            .hover(move |s| s.bg(pal.hover_subtle))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                cx.stop_propagation();
                                if this.new_chat_mode == 1 {
                                    if !this.selected_group_mids.remove(&mid_tog) {
                                        this.selected_group_mids.insert(mid_tog.clone());
                                    }
                                    cx.notify();
                                } else {
                                    st_open.update(cx, |s, _| s.line_new_chat_open = false);
                                    line_actions::line_open_chat_with_contact(
                                        st_open.clone(),
                                        ct_c.clone(),
                                        cx,
                                    );
                                }
                            }))
                            .when(grp_mode, |el| {
                                el.child(
                                    div()
                                        .size(px(18.0))
                                        .rounded(px(5.0))
                                        .border_1()
                                        .border_color(if is_sel {
                                            pal.accent_fg
                                        } else {
                                            pal.border_strong
                                        })
                                        .bg(if is_sel {
                                            pal.accent
                                        } else {
                                            gpui::transparent_black()
                                        })
                                        .flex()
                                        .items_center()
                                        .justify_center()
                                        .text_size(px(11.0))
                                        .text_color(hex(0xffffff))
                                        .child(if is_sel { "✓" } else { "" }),
                                )
                            })
                            .child(render_line_avatar(&self.store, cav, &ct.name, 28.0, false, pal.chat_bg, pal, cx))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .text_size(px(13.0))
                                    .text_color(pal.text)
                                    .truncate()
                                    .child(ct.name.clone()),
                            ),
                    );
                }
                let sel_cnt = self.selected_group_mids.len();
                let st_create_grp = self.store.clone();
                el.child(
                    div()
                        .id("line-newchat-backdrop")
                        .absolute()
                        .inset_0()
                        .bg(hexa(0x000000, 0.45))
                        .flex()
                        .items_center()
                        .justify_center()
                        .on_mouse_down(MouseButton::Left, move |_, _, cx| {
                            cx.stop_propagation();
                            st_nc_bg.update(cx, |s, cx| {
                                s.line_new_chat_open = false;
                                cx.notify();
                            });
                        })
                        .child(
                            div()
                                .w(px(380.0))
                                .p(px(16.0))
                                .rounded(px(12.0))
                                .bg(pal.surface)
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
                                                .text_color(pal.text)
                                                .child(if grp_mode {
                                                    "Tạo nhóm LINE mới"
                                                } else {
                                                    "Bắt đầu trò chuyện mới"
                                                }),
                                        )
                                        .child(
                                            div()
                                                .id("line-newchat-close")
                                                .cursor_pointer()
                                                .on_click(move |_, _, cx| {
                                                    cx.stop_propagation();
                                                    st_nc_cls.update(cx, |s, cx| {
                                                        s.line_new_chat_open = false;
                                                        cx.notify();
                                                    });
                                                })
                                                .child(icon(IconKind::Close, 15.0, pal.muted)),
                                        ),
                                )
                                .child(
                                    div()
                                        .flex()
                                        .items_center()
                                        .gap(px(6.0))
                                        .child(
                                            div()
                                                .id("line-nc-tab-dm")
                                                .flex_1()
                                                .py(px(6.0))
                                                .rounded(px(8.0))
                                                .bg(if !grp_mode {
                                                    hexa(pal.accent_rgb, 0.18)
                                                } else {
                                                    pal.chat_bg
                                                })
                                                .text_size(px(12.0))
                                                .font_weight(FontWeight::SEMIBOLD)
                                                .text_color(if !grp_mode {
                                                    pal.accent_fg
                                                } else {
                                                    pal.muted
                                                })
                                                .flex()
                                                .items_center()
                                                .justify_center()
                                                .cursor_pointer()
                                                .on_click(cx.listener(|this, _, _, cx| {
                                                    cx.stop_propagation();
                                                    this.new_chat_mode = 0;
                                                    cx.notify();
                                                }))
                                                .child("Nhắn riêng"),
                                        )
                                        .child(
                                            div()
                                                .id("line-nc-tab-grp")
                                                .flex_1()
                                                .py(px(6.0))
                                                .rounded(px(8.0))
                                                .bg(if grp_mode {
                                                    hexa(pal.accent_rgb, 0.18)
                                                } else {
                                                    pal.chat_bg
                                                })
                                                .text_size(px(12.0))
                                                .font_weight(FontWeight::SEMIBOLD)
                                                .text_color(if grp_mode {
                                                    pal.accent_fg
                                                } else {
                                                    pal.muted
                                                })
                                                .flex()
                                                .items_center()
                                                .justify_center()
                                                .cursor_pointer()
                                                .on_click(cx.listener(|this, _, window, cx| {
                                                    cx.stop_propagation();
                                                    this.new_chat_mode = 1;
                                                    this.selected_group_mids.clear();
                                                    this.group_name_input.update(cx, |i, cx| {
                                                        i.set_value("", window, cx)
                                                    });
                                                    cx.notify();
                                                }))
                                                .child("+ Tạo nhóm mới"),
                                        ),
                                )
                                .when(grp_mode, |el| {
                                    el.child(Input::new(&self.group_name_input))
                                })
                                .child(nlist)
                                .when(grp_mode, |el| {
                                    el.child(
                                        div()
                                            .id("line-nc-create-grp-btn")
                                            .w_full()
                                            .py(px(8.0))
                                            .rounded(px(8.0))
                                            .bg(pal.accent)
                                            .hover(|s| s.opacity(0.92))
                                            .text_size(px(13.0))
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(pal.accent_ink)
                                            .flex()
                                            .items_center()
                                            .justify_center()
                                            .cursor_pointer()
                                            .on_click(cx.listener(move |this, _, window, cx| {
                                                cx.stop_propagation();
                                                let gname =
                                                    this.group_name_input.read(cx).value().to_string();
                                                let mids: Vec<String> =
                                                    this.selected_group_mids.iter().cloned().collect();
                                                this.selected_group_mids.clear();
                                                this.new_chat_mode = 0;
                                                this.group_name_input.update(cx, |i, cx| {
                                                    i.set_value("", window, cx)
                                                });
                                                line_actions::line_create_group(
                                                    st_create_grp.clone(),
                                                    gname,
                                                    mids,
                                                    cx,
                                                );
                                            }))
                                            .child(format!("Tạo nhóm LINE ({sel_cnt} bạn bè)")),
                                    )
                                }),
                        ),
                )
            })
            // Modal Mời thành viên vào nhóm LINE đang mở
            .when(invite_modal_open && active_chat.is_some(), |el| {
                let st_bg = self.store.clone();
                let st_cls = self.store.clone();
                let st_sub = self.store.clone();
                let cid_inv = active_chat.clone().unwrap_or_default();
                let existing_mids: std::collections::HashSet<&str> =
                    group_members.iter().map(|m| m.mid.as_str()).collect();
                let mut inv_list = div()
                    .id("line-invite-list")
                    .max_h(px(300.0))
                    .overflow_y_scroll()
                    .flex()
                    .flex_col()
                    .gap(px(4.0));
                for (ci, ct) in contacts.iter().enumerate() {
                    if existing_mids.contains(ct.mid.as_str()) {
                        continue;
                    }
                    let is_sel = self.selected_group_mids.contains(&ct.mid);
                    let mid_tog = ct.mid.clone();
                    let cav = media_thumbs.get(&format!("av:{}", ct.mid));
                    inv_list = inv_list.child(
                        div()
                            .id(SharedString::from(format!("line-inv-ct-{ci}")))
                            .px(px(10.0))
                            .py(px(7.0))
                            .rounded(px(8.0))
                            .bg(if is_sel {
                                hexa(pal.accent_rgb, 0.16)
                            } else {
                                pal.chat_bg
                            })
                            .flex()
                            .items_center()
                            .gap(px(9.0))
                            .cursor_pointer()
                            .hover(move |s| s.bg(pal.hover_subtle))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                cx.stop_propagation();
                                if !this.selected_group_mids.remove(&mid_tog) {
                                    this.selected_group_mids.insert(mid_tog.clone());
                                }
                                cx.notify();
                            }))
                            .child(
                                div()
                                    .size(px(18.0))
                                    .rounded(px(5.0))
                                    .border_1()
                                    .border_color(if is_sel {
                                        pal.accent_fg
                                    } else {
                                        pal.border_strong
                                    })
                                    .bg(if is_sel {
                                        pal.accent
                                    } else {
                                        gpui::transparent_black()
                                    })
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .text_size(px(11.0))
                                    .text_color(hex(0xffffff))
                                    .child(if is_sel { "✓" } else { "" }),
                            )
                            .child(render_line_avatar(&self.store, cav, &ct.name, 26.0, false, pal.chat_bg, pal, cx))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .text_size(px(13.0))
                                    .text_color(pal.text)
                                    .truncate()
                                    .child(ct.name.clone()),
                            ),
                    );
                }
                let sel_n = self.selected_group_mids.len();
                el.child(
                    div()
                        .id("line-invite-backdrop")
                        .absolute()
                        .inset_0()
                        .bg(hexa(0x000000, 0.45))
                        .flex()
                        .items_center()
                        .justify_center()
                        .on_mouse_down(MouseButton::Left, move |_, _, cx| {
                            cx.stop_propagation();
                            st_bg.update(cx, |s, cx| {
                                s.line_invite_modal_open = false;
                                cx.notify();
                            });
                        })
                        .child(
                            div()
                                .w(px(370.0))
                                .p(px(16.0))
                                .rounded(px(12.0))
                                .bg(pal.surface)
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
                                                .text_color(pal.text)
                                                .child("Mời thành viên vào nhóm LINE"),
                                        )
                                        .child(
                                            div()
                                                .id("line-invite-close")
                                                .cursor_pointer()
                                                .on_click(move |_, _, cx| {
                                                    cx.stop_propagation();
                                                    st_cls.update(cx, |s, cx| {
                                                        s.line_invite_modal_open = false;
                                                        cx.notify();
                                                    });
                                                })
                                                .child(icon(IconKind::Close, 15.0, pal.muted)),
                                        ),
                                )
                                .child(inv_list)
                                .child(
                                    div()
                                        .id("line-invite-confirm")
                                        .w_full()
                                        .py(px(8.0))
                                        .rounded(px(8.0))
                                        .bg(pal.accent)
                                        .hover(|s| s.opacity(0.92))
                                        .text_size(px(13.0))
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(pal.accent_ink)
                                        .flex()
                                        .items_center()
                                        .justify_center()
                                        .cursor_pointer()
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            cx.stop_propagation();
                                            let mids: Vec<String> =
                                                this.selected_group_mids.iter().cloned().collect();
                                            this.selected_group_mids.clear();
                                            line_actions::line_invite_group_members(
                                                st_sub.clone(),
                                                cid_inv.clone(),
                                                mids,
                                                cx,
                                            );
                                        }))
                                        .child(format!("Mời vào nhóm ({sel_n} người)")),
                                ),
                        ),
                )
            })
            // Modal Đổi tên nhóm LINE
            .when_some(rename_group_modal, |el, (cid, _old_name)| {
                let st_bg = self.store.clone();
                let st_cls = self.store.clone();
                let st_ok = self.store.clone();
                let inp_ref = self.group_name_input.clone();
                el.child(
                    div()
                        .id("line-ren-grp-backdrop")
                        .absolute()
                        .inset_0()
                        .bg(hexa(0x000000, 0.45))
                        .flex()
                        .items_center()
                        .justify_center()
                        .on_mouse_down(MouseButton::Left, move |_, _, cx| {
                            cx.stop_propagation();
                            st_bg.update(cx, |s, cx| {
                                s.line_rename_group_modal = None;
                                cx.notify();
                            });
                        })
                        .child(
                            div()
                                .w(px(360.0))
                                .p(px(16.0))
                                .rounded(px(12.0))
                                .bg(pal.surface)
                                .border_1()
                                .border_color(pal.border_strong)
                                .shadow_lg()
                                .flex()
                                .flex_col()
                                .gap(px(10.0))
                                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                                .child(
                                    div()
                                        .text_size(px(14.5))
                                        .font_weight(FontWeight::BOLD)
                                        .text_color(pal.text)
                                        .child("Đổi tên nhóm LINE"),
                                )
                                .child(Input::new(&self.group_name_input))
                                .child(
                                    div()
                                        .flex()
                                        .items_center()
                                        .justify_end()
                                        .gap(px(8.0))
                                        .child(
                                            div()
                                                .id("line-ren-grp-cancel")
                                                .px(px(12.0))
                                                .py(px(6.0))
                                                .rounded(px(8.0))
                                                .bg(pal.hover_subtle)
                                                .text_size(px(12.5))
                                                .text_color(pal.text)
                                                .cursor_pointer()
                                                .on_click(move |_, _, cx| {
                                                    cx.stop_propagation();
                                                    st_cls.update(cx, |s, cx| {
                                                        s.line_rename_group_modal = None;
                                                        cx.notify();
                                                    });
                                                })
                                                .child("Huỷ"),
                                        )
                                        .child(
                                            div()
                                                .id("line-ren-grp-save")
                                                .px(px(14.0))
                                                .py(px(6.0))
                                                .rounded(px(8.0))
                                                .bg(pal.accent)
                                                .text_size(px(12.5))
                                                .font_weight(FontWeight::SEMIBOLD)
                                                .text_color(pal.accent_ink)
                                                .cursor_pointer()
                                                .on_click(move |_, _, cx| {
                                                    cx.stop_propagation();
                                                    let v = inp_ref.read(cx).value().to_string();
                                                    line_actions::line_rename_group(
                                                        st_ok.clone(),
                                                        cid.clone(),
                                                        v,
                                                        cx,
                                                    );
                                                })
                                                .child("Lưu tên nhóm"),
                                        ),
                                ),
                        ),
                )
            })
            // Modal Xác nhận Rời khỏi nhóm LINE
            .when_some(leave_confirm, |el, (cid, gname)| {
                let st_bg = self.store.clone();
                let st_no = self.store.clone();
                let st_yes = self.store.clone();
                el.child(
                    div()
                        .id("line-leave-backdrop")
                        .absolute()
                        .inset_0()
                        .bg(hexa(0x000000, 0.45))
                        .flex()
                        .items_center()
                        .justify_center()
                        .on_mouse_down(MouseButton::Left, move |_, _, cx| {
                            cx.stop_propagation();
                            st_bg.update(cx, |s, cx| {
                                s.line_leave_confirm = None;
                                cx.notify();
                            });
                        })
                        .child(
                            div()
                                .w(px(360.0))
                                .p(px(16.0))
                                .rounded(px(12.0))
                                .bg(pal.surface)
                                .border_1()
                                .border_color(pal.border_strong)
                                .shadow_lg()
                                .flex()
                                .flex_col()
                                .gap(px(10.0))
                                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                                .child(
                                    div()
                                        .text_size(px(14.5))
                                        .font_weight(FontWeight::BOLD)
                                        .text_color(hex(0xEF4444))
                                        .child("Rời khỏi nhóm LINE?"),
                                )
                                .child(
                                    div()
                                        .text_size(px(12.5))
                                        .text_color(pal.text)
                                        .whitespace_normal()
                                        .child(format!(
                                            "Bạn có chắc chắn muốn rời khỏi nhóm «{gname}» không?"
                                        )),
                                )
                                .child(
                                    div()
                                        .flex()
                                        .items_center()
                                        .justify_end()
                                        .gap(px(8.0))
                                        .child(
                                            div()
                                                .id("line-leave-cancel")
                                                .px(px(12.0))
                                                .py(px(6.0))
                                                .rounded(px(8.0))
                                                .bg(pal.hover_subtle)
                                                .text_size(px(12.5))
                                                .text_color(pal.text)
                                                .cursor_pointer()
                                                .on_click(move |_, _, cx| {
                                                    cx.stop_propagation();
                                                    st_no.update(cx, |s, cx| {
                                                        s.line_leave_confirm = None;
                                                        cx.notify();
                                                    });
                                                })
                                                .child("Huỷ"),
                                        )
                                        .child(
                                            div()
                                                .id("line-leave-ok")
                                                .px(px(14.0))
                                                .py(px(6.0))
                                                .rounded(px(8.0))
                                                .bg(hex(0xEF4444))
                                                .text_size(px(12.5))
                                                .font_weight(FontWeight::SEMIBOLD)
                                                .text_color(hex(0xffffff))
                                                .cursor_pointer()
                                                .on_click(move |_, _, cx| {
                                                    cx.stop_propagation();
                                                    line_actions::line_leave_group_confirmed(
                                                        st_yes.clone(),
                                                        cid.clone(),
                                                        cx,
                                                    );
                                                })
                                                .child("Rời nhóm"),
                                        ),
                                ),
                        ),
                )
            })
            // Modal Đổi tên Album LINE
            .when_some(rename_album_modal, |el, (cid, aid, _old_ttl)| {
                let st_bg = self.store.clone();
                let st_cls = self.store.clone();
                let st_ok = self.store.clone();
                let inp_ref = self.group_name_input.clone();
                el.child(
                    div()
                        .id("line-ren-alb-backdrop")
                        .absolute()
                        .inset_0()
                        .bg(hexa(0x000000, 0.45))
                        .flex()
                        .items_center()
                        .justify_center()
                        .on_mouse_down(MouseButton::Left, move |_, _, cx| {
                            cx.stop_propagation();
                            st_bg.update(cx, |s, cx| {
                                s.line_rename_album_modal = None;
                                cx.notify();
                            });
                        })
                        .child(
                            div()
                                .w(px(360.0))
                                .p(px(16.0))
                                .rounded(px(12.0))
                                .bg(pal.surface)
                                .border_1()
                                .border_color(pal.border_strong)
                                .shadow_lg()
                                .flex()
                                .flex_col()
                                .gap(px(10.0))
                                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                                .child(
                                    div()
                                        .text_size(px(14.5))
                                        .font_weight(FontWeight::BOLD)
                                        .text_color(pal.text)
                                        .child("Đổi tên Album ảnh LINE"),
                                )
                                .child(Input::new(&self.group_name_input))
                                .child(
                                    div()
                                        .flex()
                                        .items_center()
                                        .justify_end()
                                        .gap(px(8.0))
                                        .child(
                                            div()
                                                .id("line-ren-alb-cancel")
                                                .px(px(12.0))
                                                .py(px(6.0))
                                                .rounded(px(8.0))
                                                .bg(pal.hover_subtle)
                                                .text_size(px(12.5))
                                                .text_color(pal.text)
                                                .cursor_pointer()
                                                .on_click(move |_, _, cx| {
                                                    cx.stop_propagation();
                                                    st_cls.update(cx, |s, cx| {
                                                        s.line_rename_album_modal = None;
                                                        cx.notify();
                                                    });
                                                })
                                                .child("Huỷ"),
                                        )
                                        .child(
                                            div()
                                                .id("line-ren-alb-save")
                                                .px(px(14.0))
                                                .py(px(6.0))
                                                .rounded(px(8.0))
                                                .bg(pal.accent)
                                                .text_size(px(12.5))
                                                .font_weight(FontWeight::SEMIBOLD)
                                                .text_color(pal.accent_ink)
                                                .cursor_pointer()
                                                .on_click(move |_, _, cx| {
                                                    cx.stop_propagation();
                                                    let v = inp_ref.read(cx).value().to_string();
                                                    line_actions::line_rename_album(
                                                        st_ok.clone(),
                                                        cid.clone(),
                                                        aid.clone(),
                                                        v,
                                                        cx,
                                                    );
                                                })
                                                .child("Lưu tên Album"),
                                        ),
                                ),
                        ),
                )
            })
            // Modal Xác nhận Xoá Album LINE
            .when_some(delete_album_confirm, |el, (cid, aid, title)| {
                let st_bg = self.store.clone();
                let st_no = self.store.clone();
                let st_yes = self.store.clone();
                el.child(
                    div()
                        .id("line-del-alb-backdrop")
                        .absolute()
                        .inset_0()
                        .bg(hexa(0x000000, 0.45))
                        .flex()
                        .items_center()
                        .justify_center()
                        .on_mouse_down(MouseButton::Left, move |_, _, cx| {
                            cx.stop_propagation();
                            st_bg.update(cx, |s, cx| {
                                s.line_delete_album_confirm = None;
                                cx.notify();
                            });
                        })
                        .child(
                            div()
                                .w(px(360.0))
                                .p(px(16.0))
                                .rounded(px(12.0))
                                .bg(pal.surface)
                                .border_1()
                                .border_color(pal.border_strong)
                                .shadow_lg()
                                .flex()
                                .flex_col()
                                .gap(px(10.0))
                                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                                .child(
                                    div()
                                        .text_size(px(14.5))
                                        .font_weight(FontWeight::BOLD)
                                        .text_color(hex(0xEF4444))
                                        .child("Xoá Album ảnh LINE?"),
                                )
                                .child(
                                    div()
                                        .text_size(px(12.5))
                                        .text_color(pal.text)
                                        .whitespace_normal()
                                        .child(format!(
                                            "Toàn bộ ảnh trong Album «{title}» sẽ bị xoá khỏi phòng chat LINE."
                                        )),
                                )
                                .child(
                                    div()
                                        .flex()
                                        .items_center()
                                        .justify_end()
                                        .gap(px(8.0))
                                        .child(
                                            div()
                                                .id("line-del-alb-cancel")
                                                .px(px(12.0))
                                                .py(px(6.0))
                                                .rounded(px(8.0))
                                                .bg(pal.hover_subtle)
                                                .text_size(px(12.5))
                                                .text_color(pal.text)
                                                .cursor_pointer()
                                                .on_click(move |_, _, cx| {
                                                    cx.stop_propagation();
                                                    st_no.update(cx, |s, cx| {
                                                        s.line_delete_album_confirm = None;
                                                        cx.notify();
                                                    });
                                                })
                                                .child("Huỷ"),
                                        )
                                        .child(
                                            div()
                                                .id("line-del-alb-ok")
                                                .px(px(14.0))
                                                .py(px(6.0))
                                                .rounded(px(8.0))
                                                .bg(hex(0xEF4444))
                                                .text_size(px(12.5))
                                                .font_weight(FontWeight::SEMIBOLD)
                                                .text_color(hex(0xffffff))
                                                .cursor_pointer()
                                                .on_click(move |_, _, cx| {
                                                    cx.stop_propagation();
                                                    line_actions::line_delete_album_confirmed(
                                                        st_yes.clone(),
                                                        cid.clone(),
                                                        aid.clone(),
                                                        cx,
                                                    );
                                                })
                                                .child("Xoá Album"),
                                        ),
                                ),
                        ),
                )
            })
            .when(account_modal_open, |el| {
                el.child(self.render_account_modal(pal, accounts, account_pin_target))
            })
            .into_any_element()
    }
}
