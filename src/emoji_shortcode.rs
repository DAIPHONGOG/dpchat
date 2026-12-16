//! Bộ chuyển đổi nhanh mã biểu cảm Zalo trong ô soạn tin (`:o`, `:D`, `:))`, `:)`, `:(`,
//! `:-h`, `/-heart`, `<3`, `:grinning:`…) sang emoji Unicode mượt mà khi đang gõ.
//!
//! Quy tắc nhận diện ranh giới từ:
//! - Chỉ đổi khi đứng đầu chuỗi, sau khoảng trắng (`' '`, `'\n'`, `'\t'`) hoặc ngay sau 1 emoji khác;
//! - Chỉ đổi khi kết thúc bằng dấu cách/xuống dòng (lúc gõ) hoặc hết chuỗi (lúc gửi),
//!   nhờ đó `"12:30"`, `"http://..."`, `"foo:bar"` KHÔNG BAO GIỜ bị đổi nhầm!

/// Bảng ánh xạ mã biểu cảm Zalo (case-insensitive) sang ký tự Unicode tương ứng
/// (Unicode này khi hiển thị trong chat cũng khớp ngược về sprite Zalo trong `emoji-map.json`).
const EMOTICONS: &[(&str, &str)] = &[
    // Cười / vui
    (":))", "😂"),
    (":)))", "😂"),
    (":-))", "😂"),
    (":d", "😄"),
    (":-d", "😄"),
    (";d", "😜"),
    (";-d", "😜"),
    (":)", "🙂"),
    (":-)", "🙂"),
    (":>", "😆"),
    (":->", "😆"),
    (";-)", "😉"),
    (";)", "😉"),
    ("x-)", "😆"),
    ("8-)", "😎"),
    ("b-)", "😎"),
    ("$-)", "🤑"),
    // Buồn / khóc / ngại / bất ngờ
    (":((", "😭"),
    (":(((", "😭"),
    (":-((", "😭"),
    (":')", "😢"),
    (":(", "🙁"),
    (":-(", "🙁"),
    (":~", "😣"),
    (":o", "😮"),
    (":-o", "😮"),
    (";o", "😲"),
    (":p", "😛"),
    (":-p", "😛"),
    (";p", "😜"),
    (":*", "😘"),
    (":-*", "😘"),
    (":$", "😳"),
    (":|", "😐"),
    (":-|", "😐"),
    // Giữ nguyên `:v` (Pac-Man bản địa Zalo — không có emoji Unicode tương đương,
    // đổi sang `😏` sẽ hiển thị sai mặt cười nhếch mép trong ô soạn tin).
    (":x", "😶"),
    (":z", "😴"),
    ("|-)", "😪"),
    (":b", "😋"),
    (":!", "😬"),
    (":q", "😤"),
    (":t", "😖"),
    (":l", "😓"),
    (":-l", "😓"),
    (":-r", "🤪"),
    (":-<", "😒"),
    (":-f", "😵"),
    (":-h", "😡"),
    ("&-(", "😫"),
    ("p-(", "😠"),
    (":--|", "😑"),
    (">-|", "😠"),
    (";?", "🤔"),
    (";!", "😱"),
    (";-!", "😱"),
    (";s", "😰"),
    (";-s", "😰"),
    (";x", "🤐"),
    (";-x", "🤐"),
    (";xx", "😵"),
    (";-/", "😕"),
    ("--b", "🙄"),
    (":wipe", "😅"),
    (":-dig", "🤭"),
    (":handclap", "👏"),
    (":-bye", "👋"),
    // Biểu tượng Zalo `/-...` và `<3`
    ("<3", "❤️"),
    ("</3", "💔"),
    ("/-heart", "❤️"),
    ("/-break", "💔"),
    ("/-showlove", "😍"),
    ("/-loveu", "🥰"),
    ("/-strong", "👍"),
    ("/-weak", "👎"),
    ("/-ok", "👌"),
    ("/-v", "✌️"),
    ("/-thanks", "🙏"),
    ("/-punch", "👊"),
    ("/-no", "🙅"),
    ("/-bad", "👎"),
    ("/-rose", "🌹"),
    ("/-fade", "🥀"),
    ("/-beer", "🍺"),
    ("/-coffee", "☕"),
    ("/-cake", "🎂"),
    ("/-bd", "🎁"),
    ("/-bome", "💣"),
    ("/-shit", "💩"),
    ("/-flag", "🚩"),
    ("/-li", "⚡"),
    ("/-share", "🤝"),
    ("_()_", "🙇"),
];

/// Tra mã emoticon ASCII (không phân biệt hoa/thường) hoặc `:colon:` (tra tiếp qua `emoji-map.json`).
pub fn lookup_shortcode(token: &str) -> Option<String> {
    if token.is_empty() {
        return None;
    }
    let low = token.to_ascii_lowercase();
    for (code, uni) in EMOTICONS {
        if *code == low {
            return Some((*uni).to_string());
        }
    }
    // Mã `:colon:` (vd `:grinning:`, `:joy:`, `:fire:`) → tra trực tiếp qua sprite map chung của Zalo.
    if low.len() >= 3 && low.starts_with(':') && low.ends_with(':') {
        if let Some(pos) = crate::api::emoji_pos(&low) {
            if let Some(uni) = crate::api::emoji_unicode_for_pos(&pos) {
                return Some(uni);
            }
        }
    }
    None
}

/// Khi click 1 ô trong Emoji Picker: nếu là mã `:colon:` → trả Unicode thật để `<textarea>`
/// hiển thị emoji ngay (không chèn chữ `:grinning:` thô); mã Zalo bản địa (`:)`, `/-heart`) giữ
/// Unicode tương ứng để nhất quán và mượt trên mọi máy nhận.
pub fn resolve_picker_insert(code: &str, pos: &str) -> String {
    let trimmed = code.trim();
    if !trimmed.is_ascii() {
        return trimmed.to_string();
    }
    if trimmed.starts_with(':') && trimmed.ends_with(':') && trimmed.len() >= 3 {
        if let Some(uni) = crate::api::emoji_unicode_for_pos(pos) {
            return uni;
        }
    }
    if let Some(uni) = lookup_shortcode(trimmed) {
        return uni;
    }
    if let Some(uni) = crate::api::emoji_unicode_for_pos(pos) {
        return uni;
    }
    trimmed.to_string()
}

/// Ký tự đầu của mọi emoticon ASCII trong bảng (dùng để lọc nhanh vị trí cần thử khớp).
pub fn emoticon_start_chars() -> impl Iterator<Item = char> {
    EMOTICONS.iter().filter_map(|(code, _)| code.chars().next())
}

fn is_emoji_char(ch: char) -> bool {
    let cp = ch as u32;
    (0x1F300..=0x1FAFF).contains(&cp)
        || (0x2600..=0x27BF).contains(&cp)
        || cp == 0xFE0F
        || cp == 0x200D
}

/// Đổi ngược các emoji cốt lõi của Zalo (khi gửi đi) sang mã emoticon gốc Zalo (`:o`, `:D`, `:))`,
/// `/-heart`, `/-strong`, `:-h`, `:>`…) để cả DPZalo lẫn Zalo Mobile/PC phía nhận đều hiển thị
/// đúng bộ biểu cảm Zalo bản địa sắc nét.
pub fn to_zalo_wire_emoticons(text: &str) -> String {
    const WIRE_MAP: &[(&str, &str)] = &[
        ("😂", ":))"),
        ("😄", ":D"),
        ("🙂", ":)"),
        ("😆", ":>"),
        ("😉", ";-)"),
        ("😎", "B-)"),
        ("😭", ":-(("),
        ("😢", ":')"),
        ("🙁", ":("),
        ("😮", ":o"),
        ("😛", ":P"),
        ("😘", ":*"),
        ("😳", ":$"),
        ("😡", ":-h"),
        ("❤️", "/-heart"),
        ("❤", "/-heart"),
        ("💔", "/-break"),
        ("😍", "/-showlove"),
        ("👍", "/-strong"),
        ("👎", "/-weak"),
        ("👌", "/-ok"),
        ("✌️", "/-v"),
        ("✌", "/-v"),
        ("🙏", "/-thanks"),
        ("👊", "/-punch"),
        ("🌹", "/-rose"),
        ("🥀", "/-fade"),
        ("🍺", "/-beer"),
        ("☕", "/-coffee"),
        ("🎂", "/-cake"),
        ("🎁", "/-bd"),
        ("💣", "/-bome"),
        ("💩", "/-shit"),
        ("⚡", "/-li"),
        ("🤝", "/-share"),
        ("👋", ":-bye"),
        ("👏", ":handclap"),
    ];
    let mut out = String::with_capacity(text.len());
    let mut i = 0;
    while i < text.len() {
        let rest = &text[i..];
        let mut matched = None;
        for &(uni, code) in WIRE_MAP {
            if rest.starts_with(uni) {
                matched = Some((uni.len(), code.trim()));
                break;
            }
        }
        if let Some((len, code)) = matched {
            // Đảm bảo ranh giới gọn nếu trước/sau là chữ cái hoặc số (kể cả tiếng Việt có dấu).
            if let Some(prev) = out.chars().next_back() {
                if prev.is_alphanumeric() {
                    out.push(' ');
                }
            }
            out.push_str(code);
            i += len;
            if let Some(next) = text[i..].chars().next() {
                if next.is_alphanumeric() {
                    out.push(' ');
                }
            }
        } else {
            let ch = rest.chars().next().unwrap_or(' ');
            out.push(ch);
            i += ch.len_utf8();
        }
    }
    out
}

/// Đổi mọi shortcode hợp lệ (có ranh giới từ hợp lệ) trước khi gửi tin — xử lý trường hợp
/// người dùng gõ `"ok :D"` rồi nhấn Enter ngay không gõ dấu cách cuối.
pub fn convert_all_shortcodes(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut tok_start: Option<usize> = None;
    for (idx, ch) in text.char_indices() {
        if ch.is_whitespace() || is_emoji_char(ch) {
            if let Some(s) = tok_start.take() {
                let tok = &text[s..idx];
                if let Some(uni) = lookup_shortcode(tok) {
                    out.push_str(&uni);
                } else {
                    out.push_str(tok);
                }
            }
            out.push(ch);
        } else if tok_start.is_none() {
            tok_start = Some(idx);
        }
    }
    if let Some(s) = tok_start {
        let tok = &text[s..];
        if let Some(uni) = lookup_shortcode(tok) {
            out.push_str(&uni);
        } else {
            out.push_str(tok);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn converts_trailing_emoticon_on_send() {
        assert_eq!(convert_all_shortcodes("ok :D"), "ok 😄");
        assert_eq!(convert_all_shortcodes("Hẹn 12:30 nha :))"), "Hẹn 12:30 nha 😂");
        assert_eq!(convert_all_shortcodes("https://example.com:8080/a"), "https://example.com:8080/a");
    }

    #[test]
    fn keeps_native_zalo_codes_and_maps_wire_emoticons() {
        // Wire emoticons khi gửi lên server Zalo.
        assert_eq!(to_zalo_wire_emoticons("Ê 😮 😄 😂 ❤️ 👍"), "Ê :o :D :)) /-heart /-strong");
        // `:v` (Pac-Man) và `:3` (mặt mèo đỏ má) là mã bản địa Zalo, không có emoji Unicode tương đương:
        // giữ nguyên, không đổi nhầm sang 😏/😗 cả ở ô soạn tin lẫn lúc gửi.
        assert_eq!(lookup_shortcode(":v"), None);
        assert_eq!(lookup_shortcode(":3"), None);
        assert_eq!(convert_all_shortcodes("haha :v :3"), "haha :v :3");
    }

    #[test]
    fn emoticon_start_chars_cover_common_codes() {
        let starters: std::collections::HashSet<char> = emoticon_start_chars().collect();
        assert!(starters.contains(&':'));
        assert!(starters.contains(&'|'));
    }
}
