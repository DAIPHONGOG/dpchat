//! Quản lý mẫu Tin nhắn nhanh (`/phím_tắt`) dùng chung cho cả 3 nền tảng Zalo · LINE · Telegram.
//! Lưu bền vững dạng JSON tại `<data_dir>/quick-replies.json` và hỗ trợ tự động bung biến thời gian
//! (`{date}`, `{time}`, `{datetime}`, `{day}`) theo múi giờ địa phương.

use std::path::PathBuf;

use serde::{Deserialize, Serialize};
use time::{OffsetDateTime, Weekday};

const QUICK_REPLIES_FILE: &str = "quick-replies.json";

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct QuickReplyItem {
    pub id: String,
    /// Phím tắt không chứa dấu `/` đầu (ví dụ: `"chao"`, `"stk"`, `"hen"`).
    pub shortcut: String,
    /// Tiêu đề ngắn mô tả mẫu.
    pub title: String,
    /// Nội dung sẽ chèn vào khung chat (hỗ trợ `{date}`, `{time}`, `{datetime}`, `{day}`).
    pub content: String,
}

fn store_path() -> Option<PathBuf> {
    zalo_app::default_data_dir()
        .ok()
        .map(|d| d.join(QUICK_REPLIES_FILE))
}

pub fn default_quick_replies() -> Vec<QuickReplyItem> {
    vec![
        QuickReplyItem {
            id: "qr_chao".into(),
            shortcut: "chao".into(),
            title: "Lời chào nhanh".into(),
            content: "Chào bạn, mình đã nhận được tin nhắn rồi nhé!".into(),
        },
        QuickReplyItem {
            id: "qr_camon".into(),
            shortcut: "camon".into(),
            title: "Cảm ơn nhanh".into(),
            content: "Cảm ơn bạn rất nhiều, mình sẽ phản hồi sớm nhất có thể!".into(),
        },
        QuickReplyItem {
            id: "qr_hen".into(),
            shortcut: "hen".into(),
            title: "Báo đang bận & hẹn gọi lại".into(),
            content: "Hiện tại ({time} ngày {date}) mình đang bận một chút, lát nữa mình liên hệ lại ngay nhé!".into(),
        },
        QuickReplyItem {
            id: "qr_homnay".into(),
            shortcut: "homnay".into(),
            title: "Chèn ngày giờ hiện tại".into(),
            content: "{day}, {datetime}".into(),
        },
    ]
}

/// Chuẩn hoá phím tắt: bỏ `/` ở đầu, viết thường, chỉ giữ chữ/số/`_`/`-` (tối đa 24 ký tự).
pub fn normalize_shortcut(raw: &str) -> String {
    raw.trim()
        .trim_start_matches('/')
        .to_ascii_lowercase()
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '_' || *c == '-')
        .take(24)
        .collect()
}

pub fn load_quick_replies() -> Vec<QuickReplyItem> {
    let Some(path) = store_path() else {
        return default_quick_replies();
    };
    if !path.is_file() {
        let defaults = default_quick_replies();
        let _ = save_quick_replies(&defaults);
        return defaults;
    }
    std::fs::read_to_string(&path)
        .ok()
        .and_then(|s| serde_json::from_str::<Vec<QuickReplyItem>>(&s).ok())
        .unwrap_or_else(default_quick_replies)
}

pub fn save_quick_replies(items: &[QuickReplyItem]) -> Result<(), String> {
    let path = store_path().ok_or_else(|| "Không xác định được thư mục dữ liệu DPChat".to_string())?;
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|e| format!("Không tạo được thư mục dữ liệu: {e}"))?;
    }
    let json = serde_json::to_string_pretty(items)
        .map_err(|e| format!("Lỗi tuần tự hoá quick-replies.json: {e}"))?;
    let tmp = path.with_extension("json.tmp");
    std::fs::write(&tmp, json).map_err(|e| format!("Lỗi ghi quick-replies.json: {e}"))?;
    let _ = std::fs::remove_file(&path);
    std::fs::rename(&tmp, &path).map_err(|e| format!("Lỗi lưu quick-replies.json: {e}"))
}

fn vietnamese_weekday(w: Weekday) -> &'static str {
    match w {
        Weekday::Monday => "Thứ Hai",
        Weekday::Tuesday => "Thứ Ba",
        Weekday::Wednesday => "Thứ Tư",
        Weekday::Thursday => "Thứ Năm",
        Weekday::Friday => "Thứ Sáu",
        Weekday::Saturday => "Thứ Bảy",
        Weekday::Sunday => "Chủ Nhật",
    }
}

/// Bung các biến động `{date}`, `{time}`, `{datetime}`, `{day}` theo múi giờ hiện tại.
pub fn expand_variables(template: &str) -> String {
    let now = OffsetDateTime::now_local().unwrap_or_else(|_| OffsetDateTime::now_utc());
    expand_variables_at(template, now)
}

pub fn expand_variables_at(template: &str, now: OffsetDateTime) -> String {
    if !template.contains('{') {
        return template.to_string();
    }
    let date = format!("{:02}/{:02}/{:04}", now.day(), u8::from(now.month()), now.year());
    let time_str = format!("{:02}:{:02}", now.hour(), now.minute());
    let datetime = format!("{date} {time_str}");
    let day = vietnamese_weekday(now.weekday());
    template
        .replace("{datetime}", &datetime)
        .replace("{date}", &date)
        .replace("{time}", &time_str)
        .replace("{day}", day)
}

/// Nếu ô nhập đang bắt đầu bằng `/phimtat` (chưa có khoảng trắng hay xuống dòng), trả về từ khoá sau `/`.
pub fn leading_slash_query(draft: &str) -> Option<&str> {
    let trimmed = draft.trim_start();
    let rest = trimmed.strip_prefix('/')?;
    if rest.chars().any(|c| c.is_whitespace()) {
        return None;
    }
    Some(rest)
}

/// Lọc danh sách Tin nhắn nhanh phù hợp với từ khoá gõ sau `/`.
pub fn filter_quick_replies<'a>(
    items: &'a [QuickReplyItem],
    query: &str,
) -> Vec<&'a QuickReplyItem> {
    let q = query.trim().to_ascii_lowercase();
    if q.is_empty() {
        return items.iter().take(10).collect();
    }
    let mut hits: Vec<&QuickReplyItem> = items
        .iter()
        .filter(|it| {
            it.shortcut.to_ascii_lowercase().contains(&q)
                || it.title.to_lowercase().contains(&q)
                || it.content.to_lowercase().contains(&q)
        })
        .collect();
    hits.sort_by_key(|it| {
        let sc = it.shortcut.to_ascii_lowercase();
        if sc == q {
            0
        } else if sc.starts_with(&q) {
            1
        } else {
            2
        }
    });
    hits.truncate(10);
    hits
}

#[cfg(test)]
mod tests {
    use super::*;
    use time::{Date, Month, PrimitiveDateTime, Time, UtcOffset};

    #[test]
    fn quick_reply_shortcut_and_variable_expansion_work() {
        assert_eq!(normalize_shortcut(" /Chao_123! "), "chao_123");
        assert_eq!(leading_slash_query("/chao"), Some("chao"));
        assert_eq!(leading_slash_query("/"), Some(""));
        assert_eq!(leading_slash_query("/chao ban"), None);
        assert_eq!(leading_slash_query("xin chao"), None);

        let dt = PrimitiveDateTime::new(
            Date::from_calendar_date(2026, Month::December, 18).unwrap(),
            Time::from_hms(14, 35, 0).unwrap(),
        )
        .assume_offset(UtcOffset::from_hms(7, 0, 0).unwrap());
        let expanded = expand_variables_at("Hẹn bạn {day}, {date} lúc {time} ({datetime})", dt);
        assert_eq!(
            expanded,
            "Hẹn bạn Thứ Sáu, 18/12/2026 lúc 14:35 (18/12/2026 14:35)"
        );
    }

    #[test]
    fn quick_reply_filter_prioritizes_exact_and_prefix() {
        let items = default_quick_replies();
        let hits = filter_quick_replies(&items, "ch");
        assert!(!hits.is_empty());
        assert_eq!(hits[0].shortcut, "chao");
    }
}
