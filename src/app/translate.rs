//! Lõi Dịch tự động dùng chung cho cả 3 nền tảng (**Zalo · LINE · Telegram**):
//! - Không cần API key trả phí, tự nhận diện ngôn ngữ nguồn (`sl=auto` + nhận diện nhanh cục bộ).
//! - Mặc định dịch sang **Tiếng Việt (`vi`)**; nếu tin gốc là Tiếng Việt thì chọn thẳng **Tiếng Anh (`en`)**
//!   trong 1 lượt gọi (không bắn 2 request liên tiếp).
//! - Chống lỗi `HTTP 429 Too Many Requests` bằng **chuỗi 4 nguồn dịch dự phòng tự động**:
//!   1. `clients5.google.com/translate_a/t?client=dict-chrome-ex` (hạn mức cao, JSON gọn).
//!   2. `translate.googleapis.com/translate_a/single?client=dict-chrome-ex` & `client=at`.
//!   3. `translate.googleapis.com/translate_a/single?client=gtx`.
//!   4. **MyMemory API** (`api.mymemory.translated.net`) — nguồn độc lập hoàn toàn ngoài Google.
//! - Có **HTTP Client dùng chung** (keep-alive + User-Agent Chrome chuẩn), **bộ đệm RAM** theo `(text, target_lang)`,
//!   **bộ điều tiết hàng đợi** giãn cách `350ms`/lượt và **cooldown 60s** cho nguồn nào vừa trả 429.

use std::collections::HashMap;
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use gpui::prelude::*;
use gpui::{div, px, AnyElement, App, AsyncApp, Entity, FontWeight, MouseButton, SharedString};

use crate::app::{spawn_bg, AppStore};
use crate::ui::theme::{hex, hexa, Palette};

pub const TRANSLATE_LANGS: &[(&str, &str)] = &[
    ("vi", "VI"),
    ("en", "EN"),
    ("zh-CN", "中"),
    ("ja", "日"),
    ("ko", "한"),
];

const CHROME_UA: &str = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.0.0 Safari/537.36";

#[derive(Clone, Debug, Default)]
pub struct TranslatedMsg {
    pub src_lang: String,
    pub target_lang: String,
    pub text: String,
    pub loading: bool,
    pub error: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum ProviderId {
    GoogleClients5,
    GoogleDictChrome,
    GoogleAt,
    GoogleGtx,
    MyMemory,
}

impl ProviderId {
    fn all() -> [ProviderId; 5] {
        [
            ProviderId::GoogleClients5,
            ProviderId::GoogleDictChrome,
            ProviderId::GoogleAt,
            ProviderId::GoogleGtx,
            ProviderId::MyMemory,
        ]
    }
}

fn shared_http_client() -> &'static reqwest::Client {
    static CLIENT: OnceLock<reqwest::Client> = OnceLock::new();
    CLIENT.get_or_init(|| {
        reqwest::Client::builder()
            .timeout(Duration::from_secs(9))
            .pool_idle_timeout(Duration::from_secs(60))
            .user_agent(CHROME_UA)
            .build()
            .unwrap_or_else(|_| reqwest::Client::new())
    })
}

/// Bộ đệm kết quả dịch dùng chung trong phiên: `(trimmed_text, target_lang_lower) -> (src_lang, translated)`.
fn translation_cache() -> &'static Mutex<HashMap<(String, String), (String, String)>> {
    static CACHE: OnceLock<Mutex<HashMap<(String, String), (String, String)>>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

/// Ghi nhớ các nguồn vừa bị HTTP 429 để tạm tránh trong 60 giây, chuyển thẳng sang nguồn còn khoẻ.
fn provider_cooldowns() -> &'static Mutex<HashMap<ProviderId, Instant>> {
    static CD: OnceLock<Mutex<HashMap<ProviderId, Instant>>> = OnceLock::new();
    CD.get_or_init(|| Mutex::new(HashMap::new()))
}

/// Khoá điều tiết tốc độ gửi request mạng (tối thiểu 350ms giữa 2 yêu cầu thực ra ngoài) để tránh 429.
fn rate_limiter() -> &'static tokio::sync::Mutex<Instant> {
    static LIM: OnceLock<tokio::sync::Mutex<Instant>> = OnceLock::new();
    LIM.get_or_init(|| tokio::sync::Mutex::new(Instant::now() - Duration::from_secs(5)))
}

fn is_provider_in_cooldown(id: ProviderId) -> bool {
    provider_cooldowns()
        .lock()
        .ok()
        .and_then(|g| g.get(&id).copied())
        .is_some_and(|until| Instant::now() < until)
}

fn mark_provider_cooldown(id: ProviderId, secs: u64) {
    if let Ok(mut g) = provider_cooldowns().lock() {
        g.insert(id, Instant::now() + Duration::from_secs(secs));
    }
}

async fn pace_network_request() {
    let mut guard = rate_limiter().lock().await;
    let min_gap = Duration::from_millis(350);
    let elapsed = guard.elapsed();
    if elapsed < min_gap {
        tokio::time::sleep(min_gap - elapsed).await;
    }
    *guard = Instant::now();
}

/// Tạo khoá định danh tin nhắn Zalo duy nhất cho bộ đệm bản dịch.
pub fn zalo_msg_key(m: &crate::api::Message) -> String {
    if !m.id.trim().is_empty() && m.id.trim() != "0" {
        format!("zalo:{}", m.id.trim())
    } else if !m.cli_id.trim().is_empty() && m.cli_id.trim() != "0" {
        format!("zalo:c:{}", m.cli_id.trim())
    } else {
        format!("zalo:t:{}", m.ts)
    }
}

pub fn line_msg_key(msg_id: &str) -> String {
    format!("line:{}", msg_id.trim())
}

pub fn tg_msg_key(peer_id: i64, msg_id: i32) -> String {
    format!("tg:{peer_id}:{msg_id}")
}

fn percent_encode_utf8(input: &str) -> String {
    let mut out = String::with_capacity(input.len() * 2);
    for b in input.as_bytes() {
        let is_unreserved =
            b.is_ascii_alphanumeric() || matches!(*b, b'-' | b'_' | b'.' | b'~');
        if is_unreserved {
            out.push(*b as char);
        } else {
            out.push_str(&format!("%{:02X}", b));
        }
    }
    out
}

/// Nhận diện nhanh ngôn ngữ nguồn cục bộ dựa trên bảng chữ cái đặc trưng (Việt, Nhật, Hàn, Trung, Nga, Thái, Anh).
/// Giúp: (1) dịch Tiếng Việt -> Tiếng Anh ngay trong 1 request thay vì 2; (2) cung cấp cặp ngôn ngữ chính xác cho MyMemory.
pub fn guess_local_source_lang(text: &str) -> &'static str {
    let mut vi_marks = 0usize;
    let mut jp_kana = 0usize;
    let mut ko_hangul = 0usize;
    let mut cjk = 0usize;
    let mut cyrillic = 0usize;
    let mut thai = 0usize;

    for ch in text.chars() {
        let u = ch as u32;
        if matches!(
            ch,
            'ă' | 'Ă'
                | 'â'
                | 'Â'
                | 'đ'
                | 'Đ'
                | 'ê'
                | 'Ê'
                | 'ô'
                | 'Ô'
                | 'ơ'
                | 'Ơ'
                | 'ư'
                | 'Ư'
                | 'ả'
                | 'Ả'
                | 'ã'
                | 'Ã'
                | 'ạ'
                | 'Ạ'
                | 'ắ'
                | 'ằ'
                | 'ẳ'
                | 'ẵ'
                | 'ặ'
                | 'ấ'
                | 'ầ'
                | 'ẩ'
                | 'ẫ'
                | 'ậ'
                | 'ế'
                | 'ề'
                | 'ể'
                | 'ễ'
                | 'ệ'
                | 'ố'
                | 'ồ'
                | 'ổ'
                | 'ỗ'
                | 'ộ'
                | 'ớ'
                | 'ờ'
                | 'ở'
                | 'ỡ'
                | 'ợ'
                | 'ứ'
                | 'ừ'
                | 'ử'
                | 'ữ'
                | 'ự'
                | 'ẻ'
                | 'ẽ'
                | 'ẹ'
                | 'ỉ'
                | 'ĩ'
                | 'ị'
                | 'ỏ'
                | 'õ'
                | 'ọ'
                | 'ủ'
                | 'ũ'
                | 'ụ'
                | 'ỷ'
                | 'ỹ'
                | 'ỵ'
        ) {
            vi_marks += 1;
        } else if (0x3040..=0x30FF).contains(&u) {
            jp_kana += 1;
        } else if (0xAC00..=0xD7AF).contains(&u) || (0x1100..=0x11FF).contains(&u) {
            ko_hangul += 1;
        } else if (0x4E00..=0x9FFF).contains(&u) {
            cjk += 1;
        } else if (0x0400..=0x04FF).contains(&u) {
            cyrillic += 1;
        } else if (0x0E00..=0x0E7F).contains(&u) {
            thai += 1;
        }
    }

    if jp_kana > 0 {
        "ja"
    } else if ko_hangul > 0 {
        "ko"
    } else if cjk > 0 {
        "zh-CN"
    } else if cyrillic > 0 {
        "ru"
    } else if thai > 0 {
        "th"
    } else if vi_marks > 0 {
        "vi"
    } else {
        "en"
    }
}

/// Phân tích phản hồi JSON của `translate.googleapis.com/translate_a/single`.
pub fn parse_google_translate_json(val: &serde_json::Value) -> Result<(String, String), String> {
    let arr = val
        .as_array()
        .ok_or_else(|| "Phản hồi dịch không hợp lệ".to_string())?;
    let segments = arr
        .first()
        .and_then(|x| x.as_array())
        .ok_or_else(|| "Thiếu nội dung dịch".to_string())?;
    let mut translated = String::new();
    for seg in segments {
        if let Some(part) = seg.as_array().and_then(|s| s.first()).and_then(|v| v.as_str()) {
            translated.push_str(part);
        }
    }
    let src_lang = arr
        .get(2)
        .and_then(|v| v.as_str())
        .unwrap_or("auto")
        .to_string();
    if translated.trim().is_empty() {
        return Err("Bản dịch trả về trống".into());
    }
    Ok((src_lang, translated))
}

/// Phân tích phản hồi JSON của `clients5.google.com/translate_a/t?client=dict-chrome-ex`:
/// - Dạng 1: `[["Xin chào thế giới", "en"]]`
/// - Dạng 2: `["Xin chào thế giới"]`
pub fn parse_clients5_json(val: &serde_json::Value) -> Result<(String, String), String> {
    let arr = val
        .as_array()
        .ok_or_else(|| "Phản hồi clients5 không hợp lệ".to_string())?;
    if let Some(first) = arr.first() {
        if let Some(pair) = first.as_array() {
            let text = pair
                .first()
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();
            let src = pair
                .get(1)
                .and_then(|v| v.as_str())
                .unwrap_or("auto")
                .to_string();
            if !text.trim().is_empty() {
                return Ok((src, text));
            }
        } else if let Some(s) = first.as_str() {
            if !s.trim().is_empty() {
                return Ok(("auto".into(), s.to_string()));
            }
        }
    }
    Err("clients5 trả về trống".into())
}

/// Phân tích phản hồi JSON của `api.mymemory.translated.net/get`.
pub fn parse_mymemory_json(
    val: &serde_json::Value,
    fallback_src: &str,
) -> Result<(String, String), String> {
    if val
        .get("quotaFinished")
        .and_then(|v| v.as_bool())
        .unwrap_or(false)
    {
        return Err("MyMemory đã hết hạn mức ngày".into());
    }
    let status = val
        .get("responseStatus")
        .and_then(|v| v.as_u64())
        .unwrap_or(200);
    if status != 200 {
        return Err(format!("MyMemory trả mã {status}"));
    }
    let text = val
        .pointer("/responseData/translatedText")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .trim()
        .to_string();
    if text.is_empty() {
        return Err("MyMemory trả về trống".into());
    }
    Ok((fallback_src.to_string(), text))
}

#[derive(Debug)]
enum FetchErr {
    RateLimited(String),
    Other(String),
}

async fn fetch_from_provider(
    provider: ProviderId,
    text: &str,
    target_lang: &str,
) -> Result<(String, String), FetchErr> {
    let client = shared_http_client();
    let q = percent_encode_utf8(text);

    let (url, local_src) = match provider {
        ProviderId::GoogleClients5 => (
            format!(
                "https://clients5.google.com/translate_a/t?client=dict-chrome-ex&sl=auto&tl={target_lang}&q={q}"
            ),
            "auto",
        ),
        ProviderId::GoogleDictChrome => (
            format!(
                "https://translate.googleapis.com/translate_a/single?client=dict-chrome-ex&sl=auto&tl={target_lang}&dt=t&q={q}"
            ),
            "auto",
        ),
        ProviderId::GoogleAt => (
            format!(
                "https://translate.googleapis.com/translate_a/single?client=at&sl=auto&tl={target_lang}&dt=t&q={q}"
            ),
            "auto",
        ),
        ProviderId::GoogleGtx => (
            format!(
                "https://translate.googleapis.com/translate_a/single?client=gtx&sl=auto&tl={target_lang}&dt=t&q={q}"
            ),
            "auto",
        ),
        ProviderId::MyMemory => {
            let guessed = guess_local_source_lang(text);
            let src = if guessed.eq_ignore_ascii_case(target_lang) {
                if target_lang.eq_ignore_ascii_case("en") {
                    "vi"
                } else {
                    "en"
                }
            } else {
                guessed
            };
            let mm_tgt = if target_lang.eq_ignore_ascii_case("zh-CN") {
                "zh-CN"
            } else {
                target_lang
            };
            let pair = percent_encode_utf8(&format!("{src}|{mm_tgt}"));
            // MyMemory giới hạn 500 ký tự mỗi request
            let short_q: String = text.chars().take(480).collect();
            let sq = percent_encode_utf8(&short_q);
            (
                format!("https://api.mymemory.translated.net/get?q={sq}&langpair={pair}"),
                src,
            )
        }
    };

    let resp = client
        .get(&url)
        .header("Accept", "application/json, text/plain, */*")
        .header("Accept-Language", "vi-VN,vi;q=0.9,en-US;q=0.8,en;q=0.7")
        .send()
        .await
        .map_err(|e| FetchErr::Other(format!("Lỗi kết nối dịch: {e}")))?;

    let status = resp.status();
    if status.as_u16() == 429 {
        return Err(FetchErr::RateLimited(format!(
            "HTTP 429 Too Many Requests ({provider:?})"
        )));
    }
    if !status.is_success() {
        return Err(FetchErr::Other(format!(
            "Máy chủ dịch trả HTTP {status}"
        )));
    }
    let val: serde_json::Value = resp
        .json()
        .await
        .map_err(|e| FetchErr::Other(format!("Lỗi đọc JSON bản dịch: {e}")))?;

    let parsed = match provider {
        ProviderId::GoogleClients5 => parse_clients5_json(&val),
        ProviderId::GoogleDictChrome | ProviderId::GoogleAt | ProviderId::GoogleGtx => {
            parse_google_translate_json(&val)
        }
        ProviderId::MyMemory => parse_mymemory_json(&val, local_src),
    };
    parsed.map_err(FetchErr::Other)
}

/// Gọi dịch qua chuỗi 4 nguồn dự phòng + cache RAM + điều tiết hàng đợi + cooldown nguồn bị 429.
async fn fetch_translate_resilient(text: &str, target_lang: &str) -> Result<(String, String), String> {
    let trimmed = text.trim();
    let cache_key = (trimmed.to_string(), target_lang.to_ascii_lowercase());
    if let Ok(g) = translation_cache().lock() {
        if let Some(hit) = g.get(&cache_key) {
            return Ok(hit.clone());
        }
    }

    pace_network_request().await;

    let mut last_err = String::new();
    // Ưu tiên các nguồn không bị cooldown trước; nếu tất cả đang cooldown thì thử lại 1 vòng MyMemory/Clients5.
    let mut ordered: Vec<ProviderId> = ProviderId::all()
        .into_iter()
        .filter(|p| !is_provider_in_cooldown(*p))
        .collect();
    if ordered.is_empty() {
        ordered = vec![ProviderId::MyMemory, ProviderId::GoogleClients5];
    }

    for prov in ordered {
        match fetch_from_provider(prov, trimmed, target_lang).await {
            Ok((src, out)) => {
                if let Ok(mut g) = translation_cache().lock() {
                    if g.len() >= 400 {
                        g.clear();
                    }
                    g.insert(cache_key, (src.clone(), out.clone()));
                }
                return Ok((src, out));
            }
            Err(FetchErr::RateLimited(msg)) => {
                mark_provider_cooldown(prov, 60);
                last_err = msg;
            }
            Err(FetchErr::Other(msg)) => {
                last_err = msg;
            }
        }
    }

    if last_err.contains("429") {
        Err("Máy chủ dịch đang giới hạn lượt tạm thời — hãy thử lại sau vài giây".into())
    } else if last_err.is_empty() {
        Err("Không dịch được nội dung này".into())
    } else {
        Err(last_err)
    }
}

/// Dịch văn bản thông minh:
/// - Nếu `target_override` là `None`: kiểm tra nhanh dấu tiếng Việt cục bộ — nếu gốc là Tiếng Việt thì
///   dịch thẳng sang Tiếng Anh (`en`) chỉ trong 1 lượt gọi; ngược lại dịch sang Tiếng Việt (`vi`).
///   Nếu máy chủ báo ngôn ngữ gốc vẫn là `vi` thì tự đảo sang `en`.
pub async fn translate_smart_bg(
    text: String,
    target_override: Option<String>,
) -> Result<(String, String, String), String> {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return Err("Tin nhắn không có văn bản để dịch".into());
    }
    let initial_target = match target_override
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        Some(t) => t,
        None => {
            if guess_local_source_lang(trimmed) == "vi" {
                "en"
            } else {
                "vi"
            }
        }
    };
    let (src, out) = fetch_translate_resilient(trimmed, initial_target).await?;
    if target_override.is_none()
        && initial_target.eq_ignore_ascii_case("vi")
        && src.eq_ignore_ascii_case("vi")
    {
        let (src2, out2) = fetch_translate_resilient(trimmed, "en").await?;
        return Ok((src2, "en".to_string(), out2));
    }
    Ok((src, initial_target.to_string(), out))
}

/// Kích hoạt dịch một tin nhắn bất kỳ trên Zalo / LINE / Telegram và lưu cache vào `AppStore`.
pub fn translate_message(
    store: Entity<AppStore>,
    key: String,
    orig_text: String,
    target_override: Option<&str>,
    cx: &mut App,
) {
    let trimmed = orig_text.trim().to_string();
    if trimmed.is_empty() {
        store.update(cx, |s, cx| {
            s.show_toast("Tin nhắn này không có nội dung văn bản để dịch", true, cx);
        });
        return;
    }
    let target_owned = target_override.map(str::to_string);
    let key_for_bg = key.clone();
    let display_tgt = target_owned.clone().unwrap_or_else(|| {
        if guess_local_source_lang(&trimmed) == "vi" {
            "en".into()
        } else {
            "vi".into()
        }
    });
    store.update(cx, |s, cx| {
        if s.translated_msgs.len() >= 250 && !s.translated_msgs.contains_key(&key) {
            s.translated_msgs.clear();
        }
        s.translated_msgs.insert(
            key.clone(),
            TranslatedMsg {
                src_lang: String::new(),
                target_lang: display_tgt,
                text: String::new(),
                loading: true,
                error: String::new(),
            },
        );
        cx.notify();
    });
    cx.spawn(async move |cx: &mut AsyncApp| {
        let res = spawn_bg(translate_smart_bg(trimmed, target_owned)).await;
        let _ = cx.update(|cx| {
            store.update(cx, |s, cx| {
                match res {
                    Ok(Ok((src, tgt, translated))) => {
                        s.translated_msgs.insert(
                            key_for_bg,
                            TranslatedMsg {
                                src_lang: src,
                                target_lang: tgt,
                                text: translated,
                                loading: false,
                                error: String::new(),
                            },
                        );
                    }
                    Ok(Err(err)) => {
                        s.translated_msgs.insert(
                            key_for_bg,
                            TranslatedMsg {
                                loading: false,
                                error: err,
                                ..Default::default()
                            },
                        );
                    }
                    Err(e) => {
                        s.translated_msgs.insert(
                            key_for_bg,
                            TranslatedMsg {
                                loading: false,
                                error: format!("Lỗi dịch: {e}"),
                                ..Default::default()
                            },
                        );
                    }
                }
                cx.notify();
            });
        });
    })
    .detach();
}

pub fn hide_translation(store: Entity<AppStore>, key: String, cx: &mut App) {
    store.update(cx, |s, cx| {
        s.translated_msgs.remove(&key);
        cx.notify();
    });
}

pub fn copy_translation(store: Entity<AppStore>, text: String, cx: &mut App) {
    let ok = arboard::Clipboard::new()
        .and_then(|mut cb| cb.set_text(text))
        .is_ok();
    store.update(cx, |s, cx| {
        s.show_toast(
            if ok {
                "Đã sao chép bản dịch"
            } else {
                "Không thể sao chép bản dịch"
            },
            !ok,
            cx,
        );
    });
}

/// Bật/tắt chế độ tự động dịch tin nhắn đến cho một phòng chat (dùng chung cho Zalo, LINE, Telegram).
pub fn toggle_auto_translate_room(store: Entity<AppStore>, room_key: String, cx: &mut App) {
    store.update(cx, |s, cx| {
        let enabled = if s.auto_translate_rooms.contains(&room_key) {
            s.auto_translate_rooms.remove(&room_key);
            false
        } else {
            s.auto_translate_rooms.insert(room_key);
            true
        };
        s.show_toast(
            if enabled {
                "Đã bật Tự động dịch cho cuộc trò chuyện này"
            } else {
                "Đã tắt Tự động dịch cho cuộc trò chuyện này"
            },
            false,
            cx,
        );
        cx.notify();
    });
}

pub fn is_auto_translate_room(store: &AppStore, room_key: &str) -> bool {
    store.auto_translate_rooms.contains(room_key)
}

/// Tự động dịch tin nhắn mới đến nếu phòng chat đang bật chế độ Tự động dịch (chỉ dịch 1 lần theo key).
pub fn maybe_auto_translate(
    store: Entity<AppStore>,
    room_key: &str,
    msg_key: String,
    text: String,
    cx: &mut App,
) {
    let should = {
        let s = store.read(cx);
        s.auto_translate_rooms.contains(room_key)
            && !s.translated_msgs.contains_key(&msg_key)
            && !text.trim().is_empty()
    };
    if should {
        translate_message(store, msg_key, text, Some("vi"), cx);
    }
}

/// Vẽ khối bản dịch gọn đẹp ngay bên dưới nội dung gốc trong bong bóng của cả Zalo, LINE và Telegram.
pub fn render_translation_box(
    store: &Entity<AppStore>,
    msg_key: &str,
    orig_text: &str,
    on_colored_bubble: bool,
    pal: Palette,
    cx: &App,
) -> Option<AnyElement> {
    let tr = store.read(cx).translated_msgs.get(msg_key)?.clone();
    let fg_main = if on_colored_bubble {
        hex(0xFFFFFF)
    } else {
        pal.text
    };
    let fg_sub = if on_colored_bubble {
        hexa(0xFFFFFF, 0.78)
    } else {
        pal.muted
    };
    let sep_col = if on_colored_bubble {
        hexa(0xFFFFFF, 0.25)
    } else {
        pal.border
    };

    let mut header = div()
        .w_full()
        .flex()
        .items_center()
        .justify_between()
        .gap(px(6.0))
        .child(
            div()
                .text_size(px(10.5))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(fg_sub)
                .child(if tr.loading {
                    "🌐 Đang dịch…".to_string()
                } else if !tr.error.is_empty() {
                    "🌐 Dịch lỗi".to_string()
                } else {
                    format!(
                        "🌐 Dịch ({} → {})",
                        tr.src_lang.to_uppercase(),
                        tr.target_lang.to_uppercase()
                    )
                }),
        );

    let mut lang_bar = div().flex().items_center().gap(px(3.0));
    for (code, label) in TRANSLATE_LANGS {
        let active = tr.target_lang.eq_ignore_ascii_case(code);
        let st_l = store.clone();
        let k_l = msg_key.to_string();
        let orig_l = orig_text.to_string();
        let c_str = *code;
        lang_bar = lang_bar.child(
            div()
                .id(SharedString::from(format!("tr-lang-{msg_key}-{code}")))
                .px(px(4.0))
                .py(px(1.0))
                .rounded(px(4.0))
                .bg(if active {
                    hexa(0x2AABEE, if on_colored_bubble { 0.45 } else { 0.22 })
                } else {
                    gpui::transparent_black()
                })
                .hover(move |s| s.bg(hexa(0x2AABEE, 0.25)))
                .cursor_pointer()
                .text_size(px(9.5))
                .font_weight(if active {
                    FontWeight::BOLD
                } else {
                    FontWeight::MEDIUM
                })
                .text_color(fg_sub)
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_click(move |_, _, cx| {
                    cx.stop_propagation();
                    translate_message(st_l.clone(), k_l.clone(), orig_l.clone(), Some(c_str), cx);
                })
                .child(*label),
        );
    }

    if !tr.loading && !tr.text.is_empty() {
        let st_cp = store.clone();
        let txt_cp = tr.text.clone();
        lang_bar = lang_bar.child(
            div()
                .id(SharedString::from(format!("tr-copy-{msg_key}")))
                .px(px(4.0))
                .py(px(1.0))
                .rounded(px(4.0))
                .hover(|s| s.bg(hexa(0xFFFFFF, 0.16)))
                .cursor_pointer()
                .text_size(px(9.5))
                .text_color(fg_sub)
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_click(move |_, _, cx| {
                    cx.stop_propagation();
                    copy_translation(st_cp.clone(), txt_cp.clone(), cx);
                })
                .child("Copy"),
        );
    }

    let st_hide = store.clone();
    let k_hide = msg_key.to_string();
    lang_bar = lang_bar.child(
        div()
            .id(SharedString::from(format!("tr-hide-{msg_key}")))
            .px(px(4.0))
            .py(px(1.0))
            .rounded(px(4.0))
            .hover(|s| s.bg(hexa(0xFFFFFF, 0.16)))
            .cursor_pointer()
            .text_size(px(10.5))
            .text_color(fg_sub)
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_click(move |_, _, cx| {
                cx.stop_propagation();
                hide_translation(st_hide.clone(), k_hide.clone(), cx);
            })
            .child("×"),
    );

    header = header.child(lang_bar);

    let body = if tr.loading {
        div()
            .text_size(px(12.0))
            .text_color(fg_sub)
            .child("Đang dịch nội dung…")
    } else if !tr.error.is_empty() {
        div()
            .text_size(px(11.5))
            .text_color(if on_colored_bubble {
                hex(0xFEE2E2)
            } else {
                pal.danger
            })
            .whitespace_normal()
            .child(tr.error)
    } else {
        div()
            .text_size(px(12.8))
            .text_color(fg_main)
            .whitespace_normal()
            .child(tr.text)
    };

    Some(
        div()
            .w_full()
            .mt(px(5.0))
            .pt(px(5.0))
            .border_t_1()
            .border_color(sep_col)
            .flex()
            .flex_col()
            .gap(px(3.0))
            .child(header)
            .child(body)
            .into_any_element(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_google_translate_response_extracts_segments_and_source_lang() {
        let sample = serde_json::json!([
            [
                ["Xin chào ", "Hello ", null, null, 10],
                ["thế giới!", "world!", null, null, 10]
            ],
            null,
            "en"
        ]);
        let (src, txt) = parse_google_translate_json(&sample).unwrap();
        assert_eq!(src, "en");
        assert_eq!(txt, "Xin chào thế giới!");
    }

    #[test]
    fn parse_clients5_and_mymemory_responses_work() {
        let c5 = serde_json::json!([["Xin chào thế giới", "en"]]);
        let (src, txt) = parse_clients5_json(&c5).unwrap();
        assert_eq!(src, "en");
        assert_eq!(txt, "Xin chào thế giới");

        let mm = serde_json::json!({
            "responseData": { "translatedText": "Xin chào" },
            "quotaFinished": false,
            "responseStatus": 200
        });
        let (src2, txt2) = parse_mymemory_json(&mm, "ja").unwrap();
        assert_eq!(src2, "ja");
        assert_eq!(txt2, "Xin chào");
    }

    #[test]
    fn guess_local_source_lang_detects_vi_ja_ko_zh_en() {
        assert_eq!(guess_local_source_lang("Hôm nay trời đẹp quá"), "vi");
        assert_eq!(guess_local_source_lang("こんにちは世界"), "ja");
        assert_eq!(guess_local_source_lang("안녕하세요"), "ko");
        assert_eq!(guess_local_source_lang("你好世界"), "zh-CN");
        assert_eq!(guess_local_source_lang("Hello world"), "en");
    }
}
