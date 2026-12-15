//! Luồng đăng nhập mã QR qua cổng xác thực web (`id.zalo.me`).
//! Sau khi người dùng xác nhận trên điện thoại, cookie phiên được dùng để gọi
//! chat.zalo.me; gọi tiếp `getLoginInfo` (web type 30/ver 685) để lấy `zpw_enk`.

use crate::context::Context;
use crate::error::{Result, ZaloApiError};
use crate::qr::HttpClient;
use serde_json::Value;
use std::collections::{BTreeMap, HashMap};
use std::sync::{Mutex, OnceLock};

/// Cookie thu từ id.zalo.me, giữ thủ công để gửi tường minh sang chat.zalo.me
/// (reqwest jar scope host-only nên không tự bắc cầu).
pub(crate) fn jar() -> &'static Mutex<HashMap<String, String>> {
    static JAR: OnceLock<Mutex<HashMap<String, String>>> = OnceLock::new();
    JAR.get_or_init(|| Mutex::new(HashMap::new()))
}

pub(crate) fn absorb_cookies(headers: &reqwest::header::HeaderMap) {
    // Trong cùng một phản hồi (đặc biệt `waiting-confirm` / `checksession`), Zalo thường gửi
    // nhiều header `Set-Cookie: zpw_sek=...`: một header cấp giá trị thật cho `.chat.zalo.me`
    // và các header khác xoá `zpw_sek` cũ (giá trị rỗng / `Expires=1970` / `Max-Age=0`) trên
    // subdomain cũ. Giá trị hợp lệ trong cùng response phải luôn thắng header xoá.
    let mut valid_in_resp: HashMap<String, String> = HashMap::new();
    let mut removed_in_resp: Vec<String> = Vec::new();
    for v in headers.get_all("set-cookie").iter().filter_map(|v| v.to_str().ok()) {
        let mut parts = v.split(';');
        let first = parts.next().unwrap_or("");
        let is_expired_attr = parts.any(|attr| {
            let Some((ak, av)) = attr.split_once('=') else {
                return false;
            };
            let ak = ak.trim().to_ascii_lowercase();
            let av = av.trim();
            if ak == "max-age" {
                av.parse::<i64>().is_ok_and(|n| n <= 0)
            } else if ak == "expires" {
                let low = av.to_ascii_lowercase();
                low.contains("1970") || low.contains("1969")
            } else {
                false
            }
        });
        if let Some((k, val)) = first.split_once('=') {
            let k = k.trim();
            let val = val.trim();
            if k.is_empty() {
                continue;
            }
            if val.is_empty()
                || is_expired_attr
                || val.eq_ignore_ascii_case("EXPIRED")
                || val.eq_ignore_ascii_case("deleted")
            {
                removed_in_resp.push(k.to_string());
            } else {
                valid_in_resp.insert(k.to_string(), val.to_string());
            }
        }
    }
    let mut j = jar().lock().unwrap_or_else(|e| e.into_inner());
    for k in removed_in_resp {
        if !valid_in_resp.contains_key(&k) {
            j.remove(&k);
        }
    }
    for (k, val) in valid_in_resp {
        j.insert(k, val);
    }
}

/// Trích chỉ TÊN cookie từ các header `set-cookie` (tuyệt đối không lộ giá trị bí mật).
fn extract_cookie_names(headers: &reqwest::header::HeaderMap) -> Vec<String> {
    headers
        .get_all("set-cookie")
        .iter()
        .filter_map(|v| v.to_str().ok())
        .filter_map(|v| v.split('=').next().map(str::trim))
        .filter(|name| !name.is_empty())
        .map(str::to_string)
        .collect()
}

/// Cắt chuỗi an toàn theo biên ký tự UTF-8 (không bao giờ panic với tiếng Việt/emoji).
fn truncate_utf8(s: &str, max_bytes: usize) -> &str {
    if s.len() <= max_bytes {
        return s;
    }
    let mut end = max_bytes;
    while end > 0 && !s.is_char_boundary(end) {
        end -= 1;
    }
    &s[..end]
}

/// Client KHÔNG cookie-store: dùng cho getLoginInfo (official không gửi Cookie;
/// cookie lạ/khác session làm server trả 102).
pub fn plain_client(ua: &str) -> Result<HttpClient> {
    let mut b = reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(20))
        .http1_only()
        .user_agent(ua.to_string());
    if let Some(px) = crate::qr::lab_proxy() {
        b = b.proxy(reqwest::Proxy::all(px).map_err(|e| ZaloApiError::Message(e.to_string()))?);
    }
    b.build().map_err(|e| ZaloApiError::Message(e.to_string()))
}

/// Client với cookie jar được nạp sẵn từ CDP export (domain chuẩn).
/// Tránh double Cookie header: dùng jar của reqwest thay vì header thủ công.
pub fn jarred_client(path: &str, ua: &str) -> Result<HttpClient> {
    use reqwest::cookie::Jar;
    use std::sync::Arc;
    let txt = std::fs::read_to_string(path)
        .map_err(|e| ZaloApiError::Message(format!("read cookies: {e}")))?;
    let arr: Vec<serde_json::Value> =
        serde_json::from_str(&txt).map_err(|e| ZaloApiError::Message(format!("cookies json: {e}")))?;
    let jar = Jar::default();
    for c in arr {
        let (Some(domain), Some(name), Some(value)) = (
            c.get("domain").and_then(|x| x.as_str()),
            c.get("name").and_then(|x| x.as_str()),
            c.get("value").and_then(|x| x.as_str()),
        ) else {
            continue;
        };
        if value.is_empty() || value.eq_ignore_ascii_case("EXPIRED") {
            continue;
        }
        let host = domain.trim_start_matches('.');
        let url = format!("https://{host}/")
            .parse()
            .map_err(|e| ZaloApiError::Message(format!("cookie url: {e}")))?;
        // Giữ Domain gốc (có dấu chấm) để cookie áp dụng cho subdomain (wpa.chat.zalo.me...).
        jar.add_cookie_str(&format!("{name}={value}; Domain={domain}"), &url);
    }
    eprintln!("[webqr] jarred_client ready");
    let mut b = reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(20))
        .http1_only()
        .cookie_provider(Arc::new(jar))
        .user_agent(ua.to_string());
    if let Some(px) = std::env::var("ZALO_LAB_PROXY").ok().filter(|s| !s.is_empty()) {
        b = b.proxy(reqwest::Proxy::all(px).map_err(|e| ZaloApiError::Message(e.to_string()))?);
    }
    b.build().map_err(|e| ZaloApiError::Message(e.to_string()))
}

/// Nạp cookie thật (đã đăng nhập từ Chrome) vào jar thủ công. Dùng cho test/lab.
pub fn seed_cookies_from_json_file(path: &str) -> Result<usize> {
    let txt = std::fs::read_to_string(path)
        .map_err(|e| ZaloApiError::Message(format!("read cookies: {e}")))?;
    let arr: Vec<serde_json::Value> =
        serde_json::from_str(&txt).map_err(|e| ZaloApiError::Message(format!("cookies json: {e}")))?;
    let mut j = jar().lock().unwrap_or_else(|e| e.into_inner());
    let mut n = 0;
    for c in arr {
        if let (Some(k), Some(v)) = (
            c.get("name").and_then(|x| x.as_str()),
            c.get("value").and_then(|x| x.as_str()),
        ) {
            if !k.is_empty() && !v.is_empty() {
                j.insert(k.to_string(), v.to_string());
                n += 1;
            }
        }
    }
    Ok(n)
}

/// Nạp cookie từ chuỗi "a=b; c=d" (đã lưu sau login).
pub fn seed_cookie_string(header: &str) {
    let mut j = jar().lock().unwrap_or_else(|e| e.into_inner());
    for part in header.split(';') {
        let part = part.trim();
        if let Some((k, v)) = part.split_once('=') {
            if !k.is_empty() && !v.is_empty() && !v.eq_ignore_ascii_case("EXPIRED") {
                j.insert(k.to_string(), v.to_string());
            }
        }
    }
}

/// Xoá toàn bộ cookie trong jar tĩnh khi đăng xuất hoặc chuyển tài khoản.
pub fn clear_cookies() {
    let mut j = jar().lock().unwrap_or_else(|e| e.into_inner());
    j.clear();
}

pub fn cookie_header() -> String {
    let j = jar().lock().unwrap_or_else(|e| e.into_inner());
    let mut pairs: Vec<(&String, &String)> = j.iter().collect();
    pairs.sort_by(|a, b| a.0.cmp(b.0));
    pairs
        .into_iter()
        .map(|(k, v)| format!("{k}={v}"))
        .collect::<Vec<_>>()
        .join("; ")
}

/// Kiểm tra xem jar thủ công đã nhận được cookie phiên (`zpw_sek`) từ bước xác nhận QR hay chưa.
pub fn has_session_cookie() -> bool {
    let j = jar().lock().unwrap_or_else(|e| e.into_inner());
    j.get("zpw_sek")
        .map(|v| !v.trim().is_empty())
        .unwrap_or(false)
}

/// Danh sách TÊN cookie hiện có trong jar (chỉ tên, tuyệt đối không lộ giá trị bí mật).
pub fn cookie_names() -> Vec<String> {
    let j = jar().lock().unwrap_or_else(|e| e.into_inner());
    let mut names: Vec<String> = j.keys().cloned().collect();
    names.sort();
    names
}

pub const ACCOUNT_PAGE: &str = "https://id.zalo.me/account?continue=https%3A%2F%2Fchat.zalo.me%2F";
const CONTINUE: &str = "https://chat.zalo.me/";
const FORM: &str = "application/x-www-form-urlencoded";

/// Chuỗi User-Agent mặc định cho phiên xác thực QR (khớp Chrome Windows ổn định).
pub const WEB_UA: &str =
    "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/130.0.0.0 Safari/537.36";

/// Phiên HTTP dùng chung 1 `reqwest::cookie::Jar` chuẩn RFC 6265 xuyên suốt
/// `id.zalo.me` → `checksession` → `jr.chat.zalo.me/jr/userinfo` → `wpa.chat.zalo.me`.
/// Nhờ phân tách domain chuẩn trình duyệt, header xoá `zpw_sek` trên `id.zalo.me`
/// không bao giờ ghi đè `zpw_sek` thật trên `.zalo.me`/`.chat.zalo.me`, và cookie nội bộ
/// của `id.zalo.me` không bao giờ rò sang `wpa.chat.zalo.me`.
#[derive(Clone)]
pub struct WebQrSession {
    pub client: HttpClient,
    pub no_redirect_client: HttpClient,
    pub jar: std::sync::Arc<reqwest::cookie::Jar>,
}

pub fn new_web_qr_session() -> Result<WebQrSession> {
    let jar = std::sync::Arc::new(reqwest::cookie::Jar::default());
    let mut b1 = reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(35))
        .http1_only()
        .pool_idle_timeout(std::time::Duration::from_secs(15))
        .cookie_provider(jar.clone())
        .user_agent(WEB_UA);
    let mut b2 = reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(25))
        .http1_only()
        .cookie_provider(jar.clone())
        .redirect(reqwest::redirect::Policy::none())
        .user_agent(WEB_UA);
    if let Some(px) = crate::qr::lab_proxy() {
        b1 = b1.proxy(reqwest::Proxy::all(px.clone()).map_err(|e| ZaloApiError::Message(e.to_string()))?);
        b2 = b2.proxy(reqwest::Proxy::all(px).map_err(|e| ZaloApiError::Message(e.to_string()))?);
    }
    Ok(WebQrSession {
        client: b1.build().map_err(|e| ZaloApiError::Message(e.to_string()))?,
        no_redirect_client: b2.build().map_err(|e| ZaloApiError::Message(e.to_string()))?,
        jar,
    })
}

/// Trích chuỗi header `Cookie:` chuẩn RFC 6265 dành riêng cho một URL đích (vd. `https://wpa.chat.zalo.me/`).
pub fn cookie_header_for_url(jar: &reqwest::cookie::Jar, url_str: &str) -> String {
    use reqwest::cookie::CookieStore as _;
    let Ok(url) = url::Url::parse(url_str) else {
        return String::new();
    };
    jar.cookies(&url)
        .and_then(|hv| hv.to_str().ok().map(str::to_string))
        .unwrap_or_default()
}

fn cookie_names_in_header(header: &str) -> Vec<String> {
    let mut names: Vec<String> = header
        .split(';')
        .filter_map(|p| p.trim().split_once('=').map(|(k, _)| k.trim().to_string()))
        .filter(|k| !k.is_empty())
        .collect();
    names.sort();
    names.dedup();
    names
}

fn web_headers() -> Vec<(&'static str, &'static str)> {
    vec![
        ("accept", "*/*"),
        ("accept-language", "vi-VN,vi;q=0.9,en-US;q=0.6,en;q=0.5"),
        ("referer", "https://id.zalo.me/account?continue=https%3A%2F%2Fchat.zalo.me%2F"),
        ("origin", "https://id.zalo.me"),
    ]
}

/// HTTP client chuyên biệt cho luồng Web QR (`id.zalo.me`):
/// tắt `cookie_store` để tự quản lý cookie tập trung qua `jar()` (tránh trùng lặp header `Cookie:`).
pub fn web_qr_client() -> Result<HttpClient> {
    let mut b = reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(35))
        .http1_only()
        .pool_idle_timeout(std::time::Duration::from_secs(15))
        .cookie_store(false)
        .user_agent(WEB_UA);
    if let Some(px) = crate::qr::lab_proxy() {
        b = b.proxy(reqwest::Proxy::all(px).map_err(|e| ZaloApiError::Message(e.to_string()))?);
    }
    b.build().map_err(|e| ZaloApiError::Message(e.to_string()))
}

fn web_qr_no_redirect_client() -> Result<HttpClient> {
    let mut b = reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(25))
        .http1_only()
        .cookie_store(false)
        .redirect(reqwest::redirect::Policy::none())
        .user_agent(WEB_UA);
    if let Some(px) = crate::qr::lab_proxy() {
        b = b.proxy(reqwest::Proxy::all(px).map_err(|e| ZaloApiError::Message(e.to_string()))?);
    }
    b.build().map_err(|e| ZaloApiError::Message(e.to_string()))
}

async fn post_form(client: &HttpClient, url: &str, form: &[(&str, &str)]) -> Result<Value> {
    let body = form
        .iter()
        .map(|(k, v)| format!("{}={}", k, urlencode(v)))
        .collect::<Vec<_>>()
        .join("&");
    // waiting-scan/waiting-confirm là long-poll: server giữ request tới khi có trạng thái.
    let mut req = client
        .post(url)
        .timeout(std::time::Duration::from_secs(35))
        .header("content-type", FORM)
        .body(body);
    for (k, v) in web_headers() {
        req = req.header(k, v);
    }
    let ck = cookie_header();
    if !ck.is_empty() {
        req = req.header("cookie", ck);
    }
    let resp = req.send().await?;
    let status = resp.status();
    absorb_cookies(resp.headers());
    let cookie_names = extract_cookie_names(resp.headers());
    if !cookie_names.is_empty() {
        eprintln!(
            "[webqr] set-cookie {} -> names={:?}",
            url.rsplit('/').next().unwrap_or(url),
            cookie_names
        );
    }
    let text = resp.text().await.unwrap_or_default();
    serde_json::from_str(&text).map_err(|_| {
        ZaloApiError::Message(format!("{url} -> {status}: non-json {}B", text.len()))
    })
}

/// Long-poll tolerant: timeout/kết nối rớt = "chưa có trạng thái" (None), không phải lỗi.
async fn poll_form(client: &HttpClient, url: &str, form: &[(&str, &str)]) -> Option<Value> {
    match post_form(client, url, form).await {
        Ok(v) => {
            let t = v.to_string();
            eprintln!(
                "[webqr] {} -> {}",
                url.rsplit('/').next().unwrap_or(url),
                truncate_utf8(&t, 160)
            );
            Some(v)
        }
        Err(e) => {
            eprintln!("[webqr] poll {url} -> {e}");
            None
        }
    }
}

fn urlencode(s: &str) -> String {
    let mut o = String::new();
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || b"-_.~".contains(&b) {
            o.push(b as char);
        } else {
            o.push_str(&format!("%{b:02X}"));
        }
    }
    o
}

/// GET trang account rồi bóc version `main-<ver>.js` (đồng thời hấp thụ `zpdid`/`zlogin_session`).
pub async fn load_version(client: &HttpClient) -> Result<String> {
    clear_cookies();
    let resp = client
        .get(ACCOUNT_PAGE)
        .header("accept", "text/html,application/xhtml+xml")
        .header("referer", "https://chat.zalo.me/")
        .send()
        .await?;
    absorb_cookies(resp.headers());
    let html = resp.text().await.unwrap_or_default();
    let needle = "stc-zlogin.zdn.vn/main-";
    let mut from = 0;
    while let Some(pos) = html[from..].find(needle) {
        let start = from + pos + needle.len();
        let rest = &html[start..];
        let mut digits: String = rest.chars().take_while(|c| c.is_ascii_digit() || *c == '.').collect();
        let after = &rest[digits.len()..];
        if digits.ends_with('.') {
            digits.pop();
        }
        if !digits.is_empty() && after.starts_with("js") {
            return Ok(digits);
        }
        from = start;
    }
    Err(ZaloApiError::Message("login page: main-*.js version not found".into()))
}

#[derive(Debug, Clone)]
pub struct WebQr {
    pub version: String,
    pub code: String,
    /// base64 PNG (không prefix data:)
    pub image_b64: String,
}

/// Khởi tạo phiên QR: `logininfo` → `verify-client` → `generate`.
pub async fn request_qr(client: &HttpClient) -> Result<WebQr> {
    let version = load_version(client).await?;
    let _ = post_form(
        client,
        "https://id.zalo.me/account/logininfo",
        &[("continue", CONTINUE), ("v", &version)],
    )
    .await?;
    let _ = post_form(
        client,
        "https://id.zalo.me/account/verify-client",
        &[("type", "device"), ("continue", CONTINUE), ("v", &version)],
    )
    .await?;
    let gen = post_form(
        client,
        "https://id.zalo.me/account/authen/qr/generate",
        &[("continue", CONTINUE), ("v", &version)],
    )
    .await?;
    let data = gen
        .get("data")
        .ok_or_else(|| ZaloApiError::Message(format!("qr generate: {gen}")))?;
    let code = data
        .get("code")
        .and_then(|c| c.as_str())
        .ok_or_else(|| ZaloApiError::Message("qr generate: no code".into()))?
        .to_string();
    let image = data
        .get("image")
        .and_then(|i| i.as_str())
        .ok_or_else(|| ZaloApiError::Message("qr generate: no image".into()))?;
    let image_b64 = image
        .strip_prefix("data:image/png;base64,")
        .unwrap_or(image)
        .to_string();
    Ok(WebQr { version, code, image_b64 })
}

#[derive(Debug, Clone)]
pub enum WebQrStatus {
    Waiting,
    /// Server xoay sang mã QR bước 2 (`data.status == 4`, kèm `code` mới + `image`/`token` mới).
    /// Phải cập nhật `wqr.code` và hiển thị ảnh mới, sau đó tiếp tục gọi `waiting-scan` với `code` mới.
    Rotated { code: String, image_b64: String },
    Scanned { avatar: String, name: String },
    Confirmed,
    Declined,
    Expired,
}

/// Phân loại phản hồi JSON từ `waiting-scan` của `id.zalo.me`.
fn classify_web_scan_response(v: &Value) -> WebQrStatus {
    let ec = v.get("error_code").and_then(|c| c.as_i64()).unwrap_or(-1);
    if ec == 8 {
        return WebQrStatus::Waiting;
    }
    if ec != 0 {
        let msg = v.get("error_message").and_then(|m| m.as_str()).unwrap_or("");
        let low = msg.to_lowercase();
        if low.contains("expir") || low.contains("hết hạn") || low.contains("invalid") {
            return WebQrStatus::Expired;
        }
        return WebQrStatus::Waiting;
    }
    let data = v.get("data").cloned().unwrap_or(Value::Null);
    let status = data.get("status").and_then(|s| s.as_i64());
    let new_code = data
        .get("code")
        .and_then(|c| c.as_str())
        .unwrap_or("")
        .trim();
    let avatar = data
        .get("avatar")
        .and_then(|a| a.as_str())
        .unwrap_or("")
        .to_string();
    let name = data
        .get("display_name")
        .and_then(|n| n.as_str())
        .unwrap_or("")
        .to_string();

    // `status == 4` (MultiLayer QR / xoay mã bảo mật bước 2 trên `id.zalo.me`):
    // server cấp `code` mới cùng `image` hoặc `token`/`ntk` (82B) mới; KHÔNG nhảy sang `waiting-confirm`.
    if (status == Some(4) || (!new_code.is_empty() && avatar.is_empty() && name.is_empty()))
        && !new_code.is_empty()
    {
        let raw_img = data
            .get("image")
            .and_then(|i| i.as_str())
            .unwrap_or("")
            .trim();
        let image_b64 = if !raw_img.is_empty() {
            raw_img
                .strip_prefix("data:image/png;base64,")
                .unwrap_or(raw_img)
                .to_string()
        } else {
            let tok = data
                .get("token")
                .or_else(|| data.get("ntk"))
                .and_then(|t| t.as_str())
                .unwrap_or("")
                .trim();
            crate::qr::render_zalo_qr_png_b64(tok).unwrap_or_default()
        };
        if !image_b64.is_empty() {
            return WebQrStatus::Rotated {
                code: new_code.to_string(),
                image_b64,
            };
        }
        return WebQrStatus::Expired;
    }

    WebQrStatus::Scanned { avatar, name }
}

/// POST waiting-scan: `error_code == 8` nghĩa là chưa có gì, cứ hỏi tiếp.
pub async fn poll_scan(client: &HttpClient, qr: &WebQr) -> Result<WebQrStatus> {
    let Some(v) = poll_form(
        client,
        "https://id.zalo.me/account/authen/qr/waiting-scan",
        &[("code", &qr.code), ("continue", CONTINUE), ("v", &qr.version)],
    )
    .await
    else {
        return Ok(WebQrStatus::Waiting);
    };
    Ok(classify_web_scan_response(&v))
}

/// Kết quả kiểm tra xác nhận trên điện thoại (kèm `check_session_url` nếu server gửi `data.url`).
#[derive(Debug, Clone)]
pub struct WebQrConfirmResult {
    pub status: WebQrStatus,
    pub check_session_url: Option<String>,
}

fn parse_set_cookie_domain(raw: &str) -> Option<String> {
    for attr in raw.split(';').skip(1) {
        if let Some((ak, av)) = attr.split_once('=') {
            if ak.trim().eq_ignore_ascii_case("domain") {
                let d = av.trim().trim_start_matches('.').to_ascii_lowercase();
                if !d.is_empty() && (d == "zalo.me" || d.ends_with(".zalo.me")) {
                    return Some(d);
                }
            }
        }
    }
    None
}

fn is_clearing_set_cookie(raw: &str) -> bool {
    let mut parts = raw.split(';');
    let first = parts.next().unwrap_or("");
    let val = first.split_once('=').map(|(_, v)| v.trim()).unwrap_or("");
    if val.is_empty() || val.eq_ignore_ascii_case("EXPIRED") || val.eq_ignore_ascii_case("deleted")
    {
        return true;
    }
    parts.any(|attr| {
        let Some((ak, av)) = attr.split_once('=') else {
            return false;
        };
        let ak = ak.trim().to_ascii_lowercase();
        let av = av.trim();
        if ak == "max-age" {
            av.parse::<i64>().is_ok_and(|n| n <= 0)
        } else if ak == "expires" {
            let low = av.to_ascii_lowercase();
            low.contains("1970") || low.contains("1969")
        } else {
            false
        }
    })
}

/// Nạp toàn bộ `Set-Cookie` từ phản hồi vào `reqwest::cookie::Jar` theo đúng cơ chế của `zca-js`:
/// nếu `Set-Cookie` có `Domain=.chat.zalo.me` trả về từ `id.zalo.me`, nạp theo URL `https://chat.zalo.me/`
/// để `Jar` không bỏ qua cookie chéo subdomain (nguyên nhân làm mất `zpw_sek` ở `waiting-confirm`).
/// Đồng thời nạp các header xoá trước, header mang giá trị thật sau để giá trị thật luôn thắng.
fn store_set_cookies_into_jar(
    jar: &reqwest::cookie::Jar,
    req_url: &str,
    headers: &reqwest::header::HeaderMap,
) {
    let Ok(fallback_url) = url::Url::parse(req_url) else {
        return;
    };
    let mut clears: Vec<(&str, url::Url)> = Vec::new();
    let mut sets: Vec<(&str, url::Url)> = Vec::new();
    for raw in headers.get_all("set-cookie").iter().filter_map(|v| v.to_str().ok()) {
        let target_url = match parse_set_cookie_domain(raw) {
            Some(dom) if dom != "zalo.me" => {
                url::Url::parse(&format!("https://{dom}/")).unwrap_or_else(|_| fallback_url.clone())
            }
            _ => fallback_url.clone(),
        };
        if is_clearing_set_cookie(raw) {
            clears.push((raw, target_url));
        } else {
            sets.push((raw, target_url));
        }
    }
    for (raw, u) in clears {
        jar.add_cookie_str(raw, &u);
    }
    for (raw, u) in sets {
        jar.add_cookie_str(raw, &u);
    }
}

async fn post_form_with_jar(
    session: &WebQrSession,
    url: &str,
    form: &[(&str, &str)],
) -> Result<Value> {
    let body = form
        .iter()
        .map(|(k, v)| format!("{}={}", k, urlencode(v)))
        .collect::<Vec<_>>()
        .join("&");
    let mut req = session
        .client
        .post(url)
        .timeout(std::time::Duration::from_secs(35))
        .header("content-type", FORM)
        .body(body);
    for (k, v) in web_headers() {
        req = req.header(k, v);
    }
    let resp = req.send().await?;
    let status = resp.status();
    store_set_cookies_into_jar(&session.jar, url, resp.headers());
    let cookie_names = extract_cookie_names(resp.headers());
    if !cookie_names.is_empty() {
        eprintln!(
            "[webqr] set-cookie {} -> names={:?}",
            url.rsplit('/').next().unwrap_or(url),
            cookie_names
        );
    }
    let text = resp.text().await.unwrap_or_default();
    serde_json::from_str(&text).map_err(|_| {
        ZaloApiError::Message(format!("{url} -> {status}: non-json {}B", text.len()))
    })
}

async fn poll_form_with_jar(
    session: &WebQrSession,
    url: &str,
    form: &[(&str, &str)],
) -> Option<Value> {
    match post_form_with_jar(session, url, form).await {
        Ok(v) => {
            let t = v.to_string();
            eprintln!(
                "[webqr] {} -> {}",
                url.rsplit('/').next().unwrap_or(url),
                truncate_utf8(&t, 160)
            );
            Some(v)
        }
        Err(e) => {
            eprintln!("[webqr] poll {url} -> {e}");
            None
        }
    }
}

/// Khởi tạo phiên Web QR bằng `WebQrSession` (RFC 6265 `Jar`):
/// `GET id.zalo.me/account` → `logininfo` → `verify-client` → `generate`.
pub async fn request_qr_session(session: &WebQrSession) -> Result<WebQr> {
    let resp = session
        .client
        .get(ACCOUNT_PAGE)
        .header("accept", "text/html,application/xhtml+xml")
        .header("referer", CONTINUE)
        .send()
        .await?;
    let html = resp.text().await.unwrap_or_default();
    let needle = "stc-zlogin.zdn.vn/main-";
    let mut version = String::new();
    let mut from = 0;
    while let Some(pos) = html[from..].find(needle) {
        let start = from + pos + needle.len();
        let rest = &html[start..];
        let mut digits: String = rest
            .chars()
            .take_while(|c| c.is_ascii_digit() || *c == '.')
            .collect();
        let after = &rest[digits.len()..];
        if digits.ends_with('.') {
            digits.pop();
        }
        if !digits.is_empty() && after.starts_with("js") {
            version = digits;
            break;
        }
        from = start;
    }
    if version.is_empty() {
        return Err(ZaloApiError::Message(
            "login page: main-*.js version not found".into(),
        ));
    }
    let _ = post_form_with_jar(
        session,
        "https://id.zalo.me/account/logininfo",
        &[("continue", CONTINUE), ("v", &version)],
    )
    .await?;
    let _ = post_form_with_jar(
        session,
        "https://id.zalo.me/account/verify-client",
        &[("type", "device"), ("continue", CONTINUE), ("v", &version)],
    )
    .await?;
    let gen = post_form_with_jar(
        session,
        "https://id.zalo.me/account/authen/qr/generate",
        &[("continue", CONTINUE), ("v", &version)],
    )
    .await?;
    let data = gen
        .get("data")
        .ok_or_else(|| ZaloApiError::Message(format!("qr generate: {gen}")))?;
    let code = data
        .get("code")
        .and_then(|c| c.as_str())
        .ok_or_else(|| ZaloApiError::Message("qr generate: no code".into()))?
        .to_string();
    let image = data
        .get("image")
        .and_then(|i| i.as_str())
        .ok_or_else(|| ZaloApiError::Message("qr generate: no image".into()))?;
    let image_b64 = image
        .strip_prefix("data:image/png;base64,")
        .unwrap_or(image)
        .to_string();
    Ok(WebQr {
        version,
        code,
        image_b64,
    })
}

pub async fn poll_scan_session(session: &WebQrSession, qr: &WebQr) -> Result<WebQrStatus> {
    let Some(v) = poll_form_with_jar(
        session,
        "https://id.zalo.me/account/authen/qr/waiting-scan",
        &[("code", &qr.code), ("continue", CONTINUE), ("v", &qr.version)],
    )
    .await
    else {
        return Ok(WebQrStatus::Waiting);
    };
    Ok(classify_web_scan_response(&v))
}

pub async fn poll_confirm_session(
    session: &WebQrSession,
    qr: &WebQr,
) -> Result<WebQrConfirmResult> {
    let Some(v) = poll_form_with_jar(
        session,
        "https://id.zalo.me/account/authen/qr/waiting-confirm",
        &[("code", &qr.code), ("continue", CONTINUE), ("v", &qr.version)],
    )
    .await
    else {
        return Ok(WebQrConfirmResult {
            status: WebQrStatus::Waiting,
            check_session_url: None,
        });
    };
    let check_session_url = v
        .get("data")
        .and_then(|d| d.get("url"))
        .and_then(|u| u.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);
    let status = match v.get("error_code").and_then(|c| c.as_i64()).unwrap_or(-1) {
        0 => WebQrStatus::Confirmed,
        8 => WebQrStatus::Waiting,
        -13 => WebQrStatus::Declined,
        -14 => WebQrStatus::Expired,
        _ => {
            let msg = v
                .get("error_message")
                .and_then(|m| m.as_str())
                .unwrap_or("")
                .to_lowercase();
            if msg.contains("expir") || msg.contains("hết hạn") || msg.contains("invalid") {
                WebQrStatus::Expired
            } else {
                WebQrStatus::Waiting
            }
        }
    };
    Ok(WebQrConfirmResult {
        status,
        check_session_url,
    })
}

fn build_web_server_info_params(ctx: &Context) -> BTreeMap<String, String> {
    let mut p = BTreeMap::new();
    p.insert("imei".into(), ctx.imei.clone().unwrap_or_default());
    p.insert("type".into(), ctx.api_type.to_string());
    p.insert("client_version".into(), ctx.api_version.to_string());
    p.insert("computer_name".into(), "Web".into());
    p.insert("sp_mtn".into(), "-1".into());
    p.insert("bkt".into(), "-1".into());
    let sk = crate::crypto::get_sign_key("getserverinfo", &p);
    p.insert("signkey".into(), sk);
    p
}

/// Hoàn tất đăng nhập chuẩn trình duyệt / `zca-js` bằng `WebQrSession` (RFC 6265 `Jar`):
/// 1. `GET checksession` đúng 1 lượt (`redirect: manual`).
/// 2. `GET https://jr.chat.zalo.me/jr/userinfo` để xác thực phiên `logged=true` và nhận `zpw_sek`.
/// 3. Đồng bộ cookie sạch của `https://wpa.chat.zalo.me/` sang `webqr::jar()`.
/// 4. Gọi `getServerInfo` (`type=30, ver=695, sp_mtn=-1, bkt=-1`) → `getLoginInfo` (`zpw_ver=695&zpw_type=30&nretry=0`).
pub async fn complete_web_login_session(
    session: &WebQrSession,
    check_session_url: Option<&str>,
    ctx: &mut Context,
) -> Result<crate::qr::LoggedSession> {
    use crate::crypto::aes_cbc_decrypt_request_key;
    use crate::login::{encrypt_params, login_data_payload};
    use crate::utils::make_url;

    let cs_url = check_session_url
        .filter(|s| !s.trim().is_empty())
        .unwrap_or("https://id.zalo.me/account/checksession?continue=https%3A%2F%2Fchat.zalo.me%2Findex.html");
    // Đi hết chuỗi `Location:` redirect của `checksession` đúng như `zca-js/src/utils.ts:335-345`,
    // nạp `Set-Cookie` theo đúng thuộc tính `Domain=` ở mỗi hop.
    let mut current = cs_url.to_string();
    let mut referer = ACCOUNT_PAGE.to_string();
    for hop in 0..8usize {
        let resp = session
            .no_redirect_client
            .get(&current)
            .header(
                "accept",
                "text/html,application/xhtml+xml,application/xml;q=0.9,*/*;q=0.8",
            )
            .header("referer", &referer)
            .send()
            .await?;
        let status = resp.status();
        store_set_cookies_into_jar(&session.jar, &current, resp.headers());
        eprintln!(
            "[webqr] checksession hop#{hop} status={status} set-cookie={:?}",
            extract_cookie_names(resp.headers())
        );
        if status.is_redirection() {
            let next = resp
                .headers()
                .get("location")
                .and_then(|v| v.to_str().ok())
                .and_then(|loc| resolve_redirect_url(&current, loc));
            if let Some(next_url) = next {
                referer = "https://id.zalo.me/".to_string();
                current = next_url;
                continue;
            }
        }
        break;
    }

    let ui_resp = session
        .client
        .get("https://jr.chat.zalo.me/jr/userinfo")
        .header("accept", "*/*")
        .header("origin", "https://chat.zalo.me")
        .header("referer", CONTINUE)
        .send()
        .await?;
    let ui_status = ui_resp.status();
    store_set_cookies_into_jar(&session.jar, "https://jr.chat.zalo.me/jr/userinfo", ui_resp.headers());
    let ui_cookies = extract_cookie_names(ui_resp.headers());
    let ui_text = ui_resp.text().await.unwrap_or_default();
    let ui_json: Value = serde_json::from_str(&ui_text).unwrap_or(Value::Null);
    let logged = ui_json
        .get("data")
        .and_then(|d| d.get("logged"))
        .and_then(|b| b.as_bool())
        .unwrap_or(false);
    let chat_valid = ui_json
        .get("data")
        .and_then(|d| d.get("session_chat_valid"))
        .and_then(|b| b.as_bool());
    eprintln!(
        "[webqr] jr/userinfo status={ui_status} logged={logged} session_chat_valid={chat_valid:?} set-cookie={ui_cookies:?}"
    );

    let wpa_cookie_hdr = cookie_header_for_url(&session.jar, "https://wpa.chat.zalo.me/");
    eprintln!(
        "[webqr] wpa cookies={:?}",
        cookie_names_in_header(&wpa_cookie_hdr)
    );
    clear_cookies();
    seed_cookie_string(&wpa_cookie_hdr);

    // Gọi `getServerInfo` + `getLoginInfo` chuẩn Zalo Web (`type=30, ver=695`, `imei` khớp `WEB_UA`).
    let imei = crate::utils::new_imei(WEB_UA);
    let mut web_ctx = crate::context::create_context(
        Some(crate::context::DEFAULT_API_TYPE),
        Some(crate::context::DEFAULT_API_VERSION),
    );
    web_ctx.imei = Some(imei.clone());
    web_ctx.user_agent = Some(WEB_UA.to_string());

    let srv_params = build_web_server_info_params(&web_ctx);
    if let Ok(srv_url) = make_url(
        &web_ctx,
        "https://wpa.chat.zalo.me/api/login/getServerInfo",
        &srv_params,
        false,
    ) {
        let _ = session
            .client
            .get(&srv_url)
            .header("origin", "https://chat.zalo.me")
            .header("referer", CONTINUE)
            .send()
            .await;
    }

    let mut last_err = String::new();
    for attempt in 0..3u32 {
        if attempt > 0 {
            tokio::time::sleep(std::time::Duration::from_millis(450 * attempt as u64)).await;
        }
        let payload = login_data_payload(&web_ctx);
        let enc = encrypt_params(&web_ctx, &payload, "getlogininfo", true)?;
        let key = enc
            .enk
            .clone()
            .ok_or_else(|| ZaloApiError::MissingParam("enk".into()))?;
        let mut qp = enc.params.clone();
        qp.insert("nretry".to_string(), "0".to_string());
        // Chuẩn `zca-js`: `makeURL(..., true)` đính kèm `zpw_ver=695&zpw_type=30`.
        let url = make_url(
            &web_ctx,
            "https://wpa.chat.zalo.me/api/login/getLoginInfo",
            &qp,
            true,
        )?;
        let http = session
            .client
            .get(&url)
            .header("origin", "https://chat.zalo.me")
            .header("referer", CONTINUE)
            .send()
            .await?;
        let v: Value = http
            .json()
            .await
            .map_err(|e| ZaloApiError::Message(format!("getLoginInfo(web): {e}")))?;
        let Some(data) = v.get("data").and_then(|d| d.as_str()) else {
            last_err = format!("getLoginInfo(web): {v}");
            continue;
        };
        let inner: Value = serde_json::from_slice(&aes_cbc_decrypt_request_key(&key, data)?)?;
        let ec = inner.get("error_code").and_then(|c| c.as_i64());
        if ec == Some(0) {
            eprintln!("[webqr] getLoginInfo (Web type=30 ver=695) thành công!");
            // Cập nhật lại cookie cuối cùng cho `wpa.chat.zalo.me` sau `getLoginInfo`.
            let final_wpa_cookies = cookie_header_for_url(&session.jar, "https://wpa.chat.zalo.me/");
            if !final_wpa_cookies.is_empty() {
                clear_cookies();
                seed_cookie_string(&final_wpa_cookies);
            }
            ctx.api_type = web_ctx.api_type;
            ctx.api_version = web_ctx.api_version;
            ctx.user_agent = Some(WEB_UA.to_string());
            ctx.imei = Some(imei.clone());
            return parse_login_info_to_session(&inner["data"], imei, ctx);
        }
        last_err = format!("getLoginInfo(web) inner: {inner}");
        if ec != Some(102) {
            break;
        }
    }
    Err(ZaloApiError::Message(last_err))
}

/// POST waiting-confirm: 0 = xong, -13 = người dùng từ chối.
pub async fn poll_confirm(client: &HttpClient, qr: &WebQr) -> Result<WebQrStatus> {
    let Some(v) = poll_form(
        client,
        "https://id.zalo.me/account/authen/qr/waiting-confirm",
        &[
            ("code", &qr.code),
            ("gToken", ""),
            ("gAction", "CONFIRM_QR"),
            ("continue", CONTINUE),
            ("v", &qr.version),
        ],
    )
    .await
    else {
        return Ok(WebQrStatus::Waiting);
    };
    match v.get("error_code").and_then(|c| c.as_i64()).unwrap_or(-1) {
        0 => Ok(WebQrStatus::Confirmed),
        8 => Ok(WebQrStatus::Waiting),
        -13 => Ok(WebQrStatus::Declined),
        _ => {
            let msg = v
                .get("error_message")
                .and_then(|m| m.as_str())
                .unwrap_or("")
                .to_lowercase();
            if msg.contains("expir") || msg.contains("hết hạn") || msg.contains("invalid") {
                Ok(WebQrStatus::Expired)
            } else {
                Ok(WebQrStatus::Waiting)
            }
        }
    }
}

/// checksession + jr/userinfo để xác nhận cookie có hiệu lực.
pub async fn fetch_user(client: &HttpClient) -> Result<(String, String)> {
    let cookies = cookie_header();
    let names: Vec<String> = jar()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .keys()
        .cloned()
        .collect();
    eprintln!("[webqr] manual cookies: {} names={names:?}", cookies.len());
    let probe = client
        .get("https://chat.zalo.me/")
        .header("cookie", &cookies)
        .send()
        .await;
    if let Ok(r) = probe {
        eprintln!("[webqr] chat probe status={} final={}", r.status(), r.url());
    }
    let cs = client
        .get("https://id.zalo.me/account/checksession?continue=https%3A%2F%2Fchat.zalo.me%2Findex.html")
        .header("accept", "text/html,application/xhtml+xml")
        .header("referer", ACCOUNT_PAGE)
        .send()
        .await?;
    absorb_cookies(cs.headers());
    eprintln!("[webqr] checksession status={} final={}", cs.status(), cs.url());
    let cookie_names: Vec<String> = client
        .get("https://chat.zalo.me/")
        .header("accept", "text/html")
        .send()
        .await
        .map(|r| extract_cookie_names(r.headers()))
        .unwrap_or_default();
    eprintln!("[webqr] chat set-cookie names={cookie_names:?}");
    let resp = client
        .get("https://jr.chat.zalo.me/jr/userinfo")
        .header("accept", "*/*")
        .header("referer", CONTINUE)
        .send()
        .await?;
    let st = resp.status();
    absorb_cookies(resp.headers());
    let body = resp.text().await.unwrap_or_default();
    eprintln!("[webqr] userinfo {st} {}B {}", body.len(), truncate_utf8(&body, 200));
    let v: Value = serde_json::from_str(&body).unwrap_or(Value::Null);
    let info = &v["data"]["info"];
    Ok((
        info.get("name").and_then(|n| n.as_str()).unwrap_or("").to_string(),
        info.get("avatar").and_then(|a| a.as_str()).unwrap_or("").to_string(),
    ))
}

fn resolve_redirect_url(base_url: &str, location: &str) -> Option<String> {
    let loc = location.trim();
    if loc.is_empty() {
        return None;
    }
    if loc.starts_with("http://") || loc.starts_with("https://") {
        return Some(loc.to_string());
    }
    url::Url::parse(base_url)
        .ok()
        .and_then(|u| u.join(loc).ok())
        .map(|u| u.to_string())
}

async fn follow_redirects_absorbing_cookies(
    client: &HttpClient,
    start_url: &str,
    initial_referer: &str,
    max_hops: usize,
) -> Result<()> {
    let mut current = start_url.to_string();
    let mut referer = initial_referer.to_string();
    for hop in 0..max_hops {
        let mut req = client
            .get(&current)
            .header("accept", "text/html,application/xhtml+xml,application/xml;q=0.9,*/*;q=0.8")
            .header("referer", &referer);
        let ck = cookie_header();
        if !ck.is_empty() {
            req = req.header("cookie", ck);
        }
        let resp = req.send().await?;
        let status = resp.status();
        absorb_cookies(resp.headers());
        let added = extract_cookie_names(resp.headers());
        if !added.is_empty() {
            eprintln!("[webqr] hop#{hop} {status} set-cookie={added:?}");
        }
        if status.is_redirection() {
            let next = resp
                .headers()
                .get("location")
                .and_then(|v| v.to_str().ok())
                .and_then(|loc| resolve_redirect_url(&current, loc));
            if let Some(next_url) = next {
                referer = current;
                current = next_url;
                continue;
            }
        }
        break;
    }
    Ok(())
}

fn parse_login_info_to_session(
    info: &Value,
    imei: String,
    ctx: &mut Context,
) -> Result<crate::qr::LoggedSession> {
    let uid = match info.get("uid") {
        Some(Value::String(s)) if !s.trim().is_empty() && s.trim() != "0" => s.trim().to_string(),
        Some(Value::Number(n)) if n.to_string() != "0" => n.to_string(),
        _ => String::new(),
    };
    let secret_key = info
        .get("zpw_enk")
        .and_then(|s| s.as_str())
        .unwrap_or("")
        .to_string();
    if uid.is_empty() || secret_key.is_empty() {
        return Err(ZaloApiError::Message("getLoginInfo: thiếu uid/zpw_enk".into()));
    }
    ctx.uid = Some(uid.clone());
    ctx.secret_key = Some(secret_key.clone());
    let zpw_ws = info
        .get("zpw_ws")
        .and_then(|v| v.as_array())
        .map(|a| a.iter().filter_map(|s| s.as_str().map(str::to_string)).collect())
        .unwrap_or_default();
    Ok(crate::qr::LoggedSession {
        uid,
        secret_key,
        imei,
        zpw_ws,
        service_map: info.get("zpw_service_map_v3").cloned().unwrap_or(Value::Null),
        raw_login_info: info.clone(),
    })
}

/// Hoàn tất đăng nhập sau khi điện thoại xác nhận trên cổng Web QR (`id.zalo.me`):
/// 1. Đi qua chuỗi redirect `checksession` → `chat.zalo.me/` để gom đầy đủ cookie `zpw_sek`/`zpsid`.
/// 2. Ưu tiên gọi `qr::complete_login` (`type = 23, ver = 690`) để khớp 100% với toàn bộ API PC;
///    nếu server trả lỗi (vd `102`), tự động fallback gọi `getLoginInfo` chuẩn Web (`type = 30, ver = 685`).
pub async fn complete_web_login(ctx: &mut Context) -> Result<crate::qr::LoggedSession> {
    use crate::crypto::aes_cbc_decrypt_request_key;
    use crate::login::{encrypt_params, login_data_payload};
    use crate::utils::make_url;

    let hop_client = web_qr_no_redirect_client()?;
    let _ = follow_redirects_absorbing_cookies(
        &hop_client,
        "https://id.zalo.me/account/checksession?continue=https%3A%2F%2Fchat.zalo.me%2Findex.html",
        ACCOUNT_PAGE,
        8,
    )
    .await;
    let _ = follow_redirects_absorbing_cookies(&hop_client, CONTINUE, ACCOUNT_PAGE, 4).await;
    eprintln!("[webqr] sau checksession cookies={:?}", cookie_names());

    // Thử đường PC `complete_login` trước (đã có `zpw_sek` trên `.zalo.me`).
    let dummy_client = crate::qr::qr_http_client()?;
    match crate::qr::complete_login(&dummy_client, ctx).await {
        Ok(sess) => {
            eprintln!("[webqr] complete_login (PC type=23) thành công");
            return Ok(sess);
        }
        Err(pc_err) => {
            eprintln!("[webqr] complete_login (PC) chưa khớp ({pc_err}) -> thử Web getLoginInfo (type=30)");
        }
    }

    // Fallback chuẩn Web (`type = 30, ver = 685`) kèm đầy đủ header Cookie/Origin/Referer.
    let imei = ctx
        .imei
        .clone()
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| crate::utils::new_imei(WEB_UA));
    let mut web_ctx = crate::context::create_context(None, None);
    web_ctx.imei = Some(imei.clone());
    web_ctx.user_agent = Some(WEB_UA.to_string());
    let client = web_qr_client()?;

    let mut last_err = String::new();
    for attempt in 0..3u32 {
        if attempt > 0 {
            tokio::time::sleep(std::time::Duration::from_millis(450 * attempt as u64)).await;
        }
        let payload = login_data_payload(&web_ctx);
        let enc = encrypt_params(&web_ctx, &payload, "getlogininfo", true)?;
        let key = enc
            .enk
            .clone()
            .ok_or_else(|| ZaloApiError::MissingParam("enk".into()))?;
        let mut qp = enc.params.clone();
        qp.insert("nretry".to_string(), "0".to_string());
        let url = make_url(
            &web_ctx,
            "https://wpa.chat.zalo.me/api/login/getLoginInfo",
            &qp,
            false,
        )?;
        let mut req = client
            .get(&url)
            .header("origin", "https://chat.zalo.me")
            .header("referer", "https://chat.zalo.me/")
            .header("user-agent", WEB_UA);
        let ck = cookie_header();
        if !ck.is_empty() {
            req = req.header("cookie", ck);
        }
        let http = req.send().await?;
        absorb_cookies(http.headers());
        let v: Value = http
            .json()
            .await
            .map_err(|e| ZaloApiError::Message(format!("getLoginInfo(web): {e}")))?;
        let Some(data) = v.get("data").and_then(|d| d.as_str()) else {
            last_err = format!("getLoginInfo(web): {v}");
            continue;
        };
        let inner: Value = serde_json::from_slice(&aes_cbc_decrypt_request_key(&key, data)?)?;
        let ec = inner.get("error_code").and_then(|c| c.as_i64());
        if ec == Some(0) {
            eprintln!("[webqr] getLoginInfo (Web type=30) thành công");
            return parse_login_info_to_session(&inner["data"], imei, ctx);
        }
        last_err = format!("getLoginInfo(web) inner: {inner}");
        if ec != Some(102) {
            break;
        }
    }
    Err(ZaloApiError::Message(last_err))
}

/// getLoginInfo bằng cookie web (type 30/ver 685) → (uid, zpw_enk).
pub async fn get_login_info(_client: &HttpClient, ctx: &Context) -> Result<(String, String)> {
    let mut work = ctx.clone();
    let sess = complete_web_login(&mut work).await?;
    Ok((sess.uid, sess.secret_key))
}

#[allow(dead_code)]
fn _unused(_: BTreeMap<String, String>) {}

#[cfg(test)]
mod tests {
    use super::*;
    use reqwest::header::{HeaderMap, HeaderValue, SET_COOKIE};

    #[test]
    fn extract_cookie_names_redacts_secret_values() {
        let mut headers = HeaderMap::new();
        headers.append(
            SET_COOKIE,
            HeaderValue::from_static("zpw_sek=TOP_SECRET_SESSION_VALUE; Path=/; HttpOnly; Secure"),
        );
        headers.append(
            SET_COOKIE,
            HeaderValue::from_static("  zpsid = ANOTHER_SECRET_123 ; Domain=.zalo.me"),
        );
        headers.append(SET_COOKIE, HeaderValue::from_static("=empty_name"));

        let names = extract_cookie_names(&headers);
        assert_eq!(names, vec!["zpw_sek".to_string(), "zpsid".to_string()]);
        let serialized = format!("{names:?}");
        assert!(!serialized.contains("TOP_SECRET_SESSION_VALUE"));
        assert!(!serialized.contains("ANOTHER_SECRET_123"));
    }

    #[test]
    fn truncate_utf8_respects_vietnamese_char_boundaries() {
        let s = "Nguyễn Văn Thành — Đồng bộ tin nhắn tiếng Việt 🚀";
        for max_bytes in 0..=s.len() + 5 {
            let cut = truncate_utf8(s, max_bytes);
            assert!(cut.len() <= max_bytes);
            assert!(s.starts_with(cut));
            if max_bytes < s.len() {
                // Next character must push past max_bytes (maximal valid prefix).
                let next_ch = s[cut.len()..].chars().next().unwrap();
                assert!(cut.len() + next_ch.len_utf8() > max_bytes);
            } else {
                assert_eq!(cut, s);
            }
        }
        // Cutting inside a 3-byte Vietnamese character ('ễ' starts at byte 4, len 3)
        let vi = "Nguyễn";
        assert_eq!(truncate_utf8(vi, 5), "Nguy");
        assert_eq!(truncate_utf8(vi, 6), "Nguy");
        assert_eq!(truncate_utf8(vi, 7), "Nguyễ");
    }

    #[test]
    fn absorb_cookies_removes_expired_and_spaced_max_age_zero() {
        let mut h1 = HeaderMap::new();
        h1.append(SET_COOKIE, HeaderValue::from_static("test_c1=val1; Path=/"));
        h1.append(SET_COOKIE, HeaderValue::from_static("test_c2=val2; Path=/"));
        absorb_cookies(&h1);
        {
            let j = jar().lock().unwrap();
            assert_eq!(j.get("test_c1").map(String::as_str), Some("val1"));
            assert_eq!(j.get("test_c2").map(String::as_str), Some("val2"));
        }

        let mut h2 = HeaderMap::new();
        h2.append(
            SET_COOKIE,
            HeaderValue::from_static("test_c1=val1; Max-Age = 0; Path=/"),
        );
        h2.append(
            SET_COOKIE,
            HeaderValue::from_static(
                "test_c2=val2; Expires=Thu, 01 Jan 1970 00:00:00 GMT; Path=/",
            ),
        );
        absorb_cookies(&h2);
        let j = jar().lock().unwrap();
        assert!(!j.contains_key("test_c1"));
        assert!(!j.contains_key("test_c2"));
    }

    #[test]
    fn resolve_redirect_url_and_parse_web_login_session() {
        assert_eq!(
            resolve_redirect_url("https://id.zalo.me/account/checksession", "/index.html"),
            Some("https://id.zalo.me/index.html".into())
        );
        assert_eq!(
            resolve_redirect_url("https://id.zalo.me/account/checksession", "https://chat.zalo.me/"),
            Some("https://chat.zalo.me/".into())
        );
        let mut ctx = crate::context::create_pc_context(None);
        let info = serde_json::json!({
            "uid": "1638179590741156401",
            "zpw_enk": "TEST_SECRET_KEY_123",
            "zpw_ws": ["wss://ws1.zalo.me"],
            "zpw_service_map_v3": {"chat": ["https://tt-chat4-wpa.chat.zalo.me"]}
        });
        let sess = parse_login_info_to_session(&info, "imei-1".into(), &mut ctx).unwrap();
        assert_eq!(sess.uid, "1638179590741156401");
        assert_eq!(sess.secret_key, "TEST_SECRET_KEY_123");
        assert_eq!(sess.zpw_ws, vec!["wss://ws1.zalo.me".to_string()]);
    }

    #[test]
    fn classify_web_scan_status_4_rotates_code_and_image_instead_of_scanned() {
        // Trường hợp 1: status=4 kèm ảnh `data:image/png;base64,...` sẵn.
        let with_img = serde_json::json!({
            "error_code": 0,
            "error_message": "Thành công",
            "data": {
                "status": 4,
                "master_id": "861ff108df283eeeb823a8b469d4c75d",
                "chatUid": "2079426429056061883",
                "code": "X5P4H.1.1797309302318.abc",
                "image": "data:image/png;base64,AAAA1234"
            }
        });
        match classify_web_scan_response(&with_img) {
            WebQrStatus::Rotated { code, image_b64 } => {
                assert_eq!(code, "X5P4H.1.1797309302318.abc");
                assert_eq!(image_b64, "AAAA1234");
            }
            other => panic!("expected Rotated, got {other:?}"),
        }

        // Trường hợp 2: status=4 chỉ có `token` (không có `image`) -> tự dựng PNG base64.
        let with_token_only = serde_json::json!({
            "error_code": 0,
            "error_message": "Thành công",
            "data": {
                "status": 4,
                "master_id": "861ff108df283eeeb823a8b469d4c75d",
                "chatUid": "2079426429056061883",
                "code": "X5P4H.1.1797309302318.def",
                "token": "zaloqr:v2_GZCnJ4WkCIunDpatCp0vCp4nD3CnBcCtPJKoPcLZDp8pP3anEMPZE6PXD3SuDZSsP6GoCZ0o"
            }
        });
        match classify_web_scan_response(&with_token_only) {
            WebQrStatus::Rotated { code, image_b64 } => {
                assert_eq!(code, "X5P4H.1.1797309302318.def");
                assert!(!image_b64.is_empty());
            }
            other => panic!("expected Rotated from token, got {other:?}"),
        }

        // Trường hợp 3: đã quét thật có avatar/display_name -> Scanned.
        let scanned = serde_json::json!({
            "error_code": 0,
            "data": {
                "avatar": "https://s120-ava-talk.zadn.vn/a.jpg",
                "display_name": "Phong"
            }
        });
        assert!(matches!(
            classify_web_scan_response(&scanned),
            WebQrStatus::Scanned { .. }
        ));
    }

    #[test]
    fn absorb_cookies_keeps_valid_zpw_sek_when_same_response_also_clears_other_domain() {
        let mut h = HeaderMap::new();
        h.append(
            SET_COOKIE,
            HeaderValue::from_static("zpw_sek=REAL_SESSION_KEY_ABC; Domain=.chat.zalo.me; Path=/"),
        );
        h.append(
            SET_COOKIE,
            HeaderValue::from_static("zpw_sek=; Expires=Thu, 01 Jan 1970 00:00:00 GMT; Domain=id.zalo.me"),
        );
        h.append(
            SET_COOKIE,
            HeaderValue::from_static("zpw_sek=EXPIRED; Max-Age=0; Path=/"),
        );
        absorb_cookies(&h);
        let j = jar().lock().unwrap();
        assert_eq!(
            j.get("zpw_sek").map(String::as_str),
            Some("REAL_SESSION_KEY_ABC")
        );
    }

    #[test]
    fn store_set_cookies_into_jar_preserves_cross_subdomain_zpw_sek_from_id_zalo_me() {
        let jar = reqwest::cookie::Jar::default();
        let mut h = HeaderMap::new();
        // Mô phỏng chính xác response `waiting-confirm` của `id.zalo.me` trả `zpw_sek` cho `.chat.zalo.me`
        // kèm header xoá `zpw_sek` cũ trên `id.zalo.me`.
        h.append(
            SET_COOKIE,
            HeaderValue::from_static("zpw_sek=REAL_CHAT_SEK_999; Domain=.chat.zalo.me; Path=/"),
        );
        h.append(
            SET_COOKIE,
            HeaderValue::from_static(
                "zpw_sek=; Expires=Thu, 01 Jan 1970 00:00:00 GMT; Domain=id.zalo.me; Path=/",
            ),
        );
        h.append(
            SET_COOKIE,
            HeaderValue::from_static("zlogin_session=ID_ONLY; Domain=id.zalo.me; Path=/"),
        );
        h.append(
            SET_COOKIE,
            HeaderValue::from_static("zpsid=REAL_ZPSID_888; Domain=.zalo.me; Path=/"),
        );

        store_set_cookies_into_jar(
            &jar,
            "https://id.zalo.me/account/authen/qr/waiting-confirm",
            &h,
        );

        let wpa = cookie_header_for_url(&jar, "https://wpa.chat.zalo.me/api/login/getLoginInfo");
        assert!(wpa.contains("zpw_sek=REAL_CHAT_SEK_999"), "wpa={wpa}");
        assert!(wpa.contains("zpsid=REAL_ZPSID_888"), "wpa={wpa}");
        assert!(!wpa.contains("zlogin_session"), "wpa={wpa}");
    }

    #[test]
    fn rfc6265_jar_isolates_id_cookies_and_keeps_zpw_sek_for_wpa() {
        let jar = reqwest::cookie::Jar::default();
        let id_url: url::Url = "https://id.zalo.me/account/authen/qr/waiting-confirm"
            .parse()
            .unwrap();
        let jr_url: url::Url = "https://jr.chat.zalo.me/jr/userinfo".parse().unwrap();

        jar.add_cookie_str("zpw_sek=REAL_ZALO_SEK; Domain=.zalo.me; Path=/", &id_url);
        jar.add_cookie_str(
            "zpw_sek=; Expires=Thu, 01 Jan 1970 00:00:00 GMT; Domain=id.zalo.me; Path=/",
            &id_url,
        );
        jar.add_cookie_str("zlogin_session=ID_ONLY; Domain=id.zalo.me; Path=/", &id_url);
        jar.add_cookie_str("zpsid=REAL_ZPSID; Domain=.zalo.me; Path=/", &id_url);
        jar.add_cookie_str("zpw_sek=REAL_CHAT_SEK; Domain=.chat.zalo.me; Path=/", &jr_url);

        let wpa = cookie_header_for_url(&jar, "https://wpa.chat.zalo.me/api/login/getLoginInfo");
        assert!(wpa.contains("zpw_sek=REAL_CHAT_SEK") || wpa.contains("zpw_sek=REAL_ZALO_SEK"));
        assert!(wpa.contains("zpsid=REAL_ZPSID"));
        assert!(!wpa.contains("zlogin_session"));

        let mut ctx = crate::context::create_context(None, None);
        ctx.imei = Some("test-imei".into());
        let sp = build_web_server_info_params(&ctx);
        assert_eq!(sp.get("type").map(String::as_str), Some("30"));
        assert_eq!(sp.get("client_version").map(String::as_str), Some("695"));
        assert_eq!(sp.get("sp_mtn").map(String::as_str), Some("-1"));
        assert_eq!(sp.get("bkt").map(String::as_str), Some("-1"));
        assert!(sp.get("signkey").is_some_and(|s| s.len() == 32));
    }
}
