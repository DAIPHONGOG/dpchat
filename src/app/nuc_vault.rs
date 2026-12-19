//! Giao tiếp với Trạm lưu giữ tin nhắn 24/7 (`dpchat-vault`) chạy trên Intel NUC:
//! - Kiểm tra trạng thái hoạt động, đăng nhập QR LINE độc lập cho NUC (DESKTOPMAC) ngay từ Cài đặt DPChat.
//! - Tự động kéo bổ sung các tin nhắn & ảnh gốc đã bị thu hồi trong lúc tắt PC về Tab 4 (Tin thu hồi) trên PC.
//! - Bảo vệ 100% bằng Bearer Token lưu cục bộ tại `<data_dir>/nuc-vault.token` (ngoài Git).

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::Duration;

use base64::Engine as _;
use gpui::{App, AsyncApp, Entity};
use ring::aead::{Aad, LessSafeKey, Nonce, UnboundKey, AES_256_GCM};
use ring::rand::{SecureRandom, SystemRandom};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::api;
use crate::app::{chat_actions, line_actions, spawn_bg, telegram_actions, AppStore};
use crate::system::window_state::ShellSettings;

static NUC_QR_POLL_GEN: AtomicU64 = AtomicU64::new(0);
static NUC_TG_QR_POLL_GEN: AtomicU64 = AtomicU64::new(0);
static ZALO_HB_STARTED: AtomicBool = AtomicBool::new(false);

fn last_sent_zalo_session_hash() -> &'static Mutex<String> {
    static HASH: OnceLock<Mutex<String>> = OnceLock::new();
    HASH.get_or_init(|| Mutex::new(String::new()))
}

#[derive(Clone, Debug, Default)]
pub struct NucVaultUiState {
    pub online: bool,
    pub checking: bool,
    pub version: String,
    pub uptime_secs: u64,
    pub line_logged_in: bool,
    pub line_name: String,
    pub line_mid: String,
    pub line_has_e2ee: bool,
    pub line_conversations_count: usize,
    pub line_recalled_count: i64,
    pub qr_status: String,
    pub qr_png_b64: String,
    pub qr_pin: String,
    pub qr_msg: String,
    pub last_error: String,
    pub pulling: bool,
    pub zalo_handover_ready: bool,
    pub zalo_mode: String,
    pub zalo_uid: String,
    pub zalo_has_session: bool,
    pub zalo_ws_connected: bool,
    pub zalo_recalled_count: i64,
    pub zalo_cached_count: i64,
    pub zalo_last_error: String,
    pub zalo_pulling: bool,
    pub tg_vault_ready: bool,
    pub tg_api_configured: bool,
    pub tg_logged_in: bool,
    pub tg_name: String,
    pub tg_username: String,
    pub tg_deleted_count: i64,
    pub tg_qr_status: String,
    pub tg_qr_png_b64: String,
    pub tg_qr_hint: String,
    pub tg_qr_msg: String,
    pub tg_last_error: String,
    pub tg_pulling: bool,
}

#[derive(Clone, Debug, Default)]
pub struct NucVaultPullResult {
    pub total_from_nuc: usize,
    pub merged_count: usize,
    pub images_downloaded: usize,
}

#[derive(Deserialize, Default)]
struct VaultQrPayload {
    #[serde(default)]
    status: String,
    #[serde(default)]
    qr_png_b64: String,
    #[serde(default)]
    pin: String,
    #[serde(default)]
    message: String,
}

#[derive(Deserialize, Default)]
struct VaultTgQrPayload {
    #[serde(default)]
    status: String,
    #[serde(default)]
    qr_png_b64: String,
    #[serde(default)]
    hint: String,
    #[serde(default)]
    message: String,
}

#[derive(Deserialize, Default)]
struct VaultStatusPayload {
    #[serde(default)]
    version: String,
    #[serde(default)]
    uptime_secs: u64,
    #[serde(default)]
    line_logged_in: bool,
    #[serde(default)]
    line_name: String,
    #[serde(default)]
    line_mid: String,
    #[serde(default)]
    line_has_e2ee: bool,
    #[serde(default)]
    line_conversations_count: usize,
    #[serde(default)]
    line_recalled_count: i64,
    #[serde(default)]
    qr: VaultQrPayload,
    #[serde(default)]
    zalo_handover_ready: bool,
    #[serde(default)]
    zalo_mode: String,
    #[serde(default)]
    zalo_uid: String,
    #[serde(default)]
    zalo_has_session: bool,
    #[serde(default)]
    zalo_ws_connected: bool,
    #[serde(default)]
    zalo_recalled_count: i64,
    #[serde(default)]
    zalo_cached_count: i64,
    #[serde(default)]
    zalo_last_error: String,
    #[serde(default)]
    tg_vault_ready: bool,
    #[serde(default)]
    tg_api_configured: bool,
    #[serde(default)]
    tg_logged_in: bool,
    #[serde(default)]
    tg_name: String,
    #[serde(default)]
    tg_username: String,
    #[serde(default)]
    tg_deleted_count: i64,
    #[serde(default)]
    tg_qr: VaultTgQrPayload,
    #[serde(default)]
    tg_last_error: String,
}

#[derive(Deserialize)]
struct VaultTgDeletedEntry {
    msg: telegram_app::TelegramMessage,
    #[serde(default)]
    has_cached_image: bool,
}

#[derive(Deserialize, Default)]
struct VaultTgDeletedResponse {
    #[serde(default)]
    items: Vec<VaultTgDeletedEntry>,
}

#[derive(Deserialize, Default)]
struct VaultTgApiConfigPayload {
    #[serde(default)]
    configured: bool,
    #[serde(default)]
    api_id: i32,
    #[serde(default)]
    api_hash: String,
}

#[derive(Deserialize)]
struct VaultZaloRecalledEntry {
    #[serde(default)]
    msg_id: String,
    #[serde(default)]
    cli_msg_id: String,
    #[serde(default)]
    thread_id: String,
    #[serde(default)]
    mine: bool,
    #[serde(default)]
    sender: String,
    #[serde(default)]
    sender_uid: String,
    #[serde(default)]
    orig_text: String,
    #[serde(default)]
    orig_type: String,
    #[serde(default)]
    orig_content: String,
    #[serde(default)]
    ts: i64,
    #[serde(default)]
    has_cached_image: bool,
}

#[derive(Deserialize, Default)]
struct VaultZaloRecalledResponse {
    #[serde(default)]
    items: Vec<VaultZaloRecalledEntry>,
}

#[derive(Serialize)]
struct ZaloVaultSessionWire<'a> {
    uid: &'a str,
    cookies: &'a str,
    zpw_ws: &'a [String],
    user_agent: &'a str,
}

fn is_lan_host(host: &str) -> bool {
    let h = host.trim().to_ascii_lowercase();
    if h == "localhost" || h == "127.0.0.1" || h.starts_with("192.168.") || h.starts_with("10.") {
        return true;
    }
    if let Some(rest) = h.strip_prefix("172.") {
        if let Some(second) = rest.split('.').next().and_then(|x| x.parse::<u8>().ok()) {
            return (16..=31).contains(&second);
        }
    }
    false
}

/// Chỉ trả địa chỉ Trạm NUC nếu là địa chỉ mạng LAN cục bộ (đảm bảo PC & NUC cùng IP WAN cho Zalo).
fn lan_vault_base_url(cfg: &ShellSettings) -> Option<String> {
    let raw = cfg.nuc_vault_url.trim().trim_end_matches('/');
    if raw.is_empty() {
        return None;
    }
    let after_scheme = raw
        .strip_prefix("http://")
        .or_else(|| raw.strip_prefix("https://"))?;
    let host_port = after_scheme.split('/').next().unwrap_or("");
    let host = host_port.split(':').next().unwrap_or("");
    is_lan_host(host).then(|| raw.to_string())
}

fn encrypt_zalo_session_for_nuc(
    api_token: &str,
    uid: &str,
    cookies: &str,
    zpw_ws: &[String],
) -> Result<String, String> {
    let mut hasher = Sha256::new();
    hasher.update(b"dpchat-vault-zalo-v1:");
    hasher.update(api_token.trim().as_bytes());
    let key_bytes = hasher.finalize();

    let unbound = UnboundKey::new(&AES_256_GCM, &key_bytes[..32])
        .map_err(|_| "không khởi tạo được khoá AES-256-GCM".to_string())?;
    let key = LessSafeKey::new(unbound);

    let mut nonce_bytes = [0u8; 12];
    SystemRandom::new()
        .fill(&mut nonce_bytes)
        .map_err(|_| "không sinh được nonce ngẫu nhiên".to_string())?;
    let wire = ZaloVaultSessionWire {
        uid,
        cookies,
        zpw_ws,
        user_agent: zalo_core::context::PC_USER_AGENT,
    };
    let mut in_out =
        serde_json::to_vec(&wire).map_err(|e| format!("lỗi đóng gói phiên Zalo: {e}"))?;
    key.seal_in_place_append_tag(
        Nonce::assume_unique_for_key(nonce_bytes),
        Aad::empty(),
        &mut in_out,
    )
    .map_err(|_| "mã hoá AES-256-GCM phiên Zalo thất bại".to_string())?;

    let mut out = Vec::with_capacity(12 + in_out.len());
    out.extend_from_slice(&nonce_bytes);
    out.extend_from_slice(&in_out);
    Ok(base64::engine::general_purpose::STANDARD.encode(out))
}

fn compute_session_fingerprint(uid: &str, cookies: &str, zpw_ws: &[String]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(uid.as_bytes());
    hasher.update(b"|");
    hasher.update(cookies.as_bytes());
    for w in zpw_ws {
        hasher.update(b"|");
        hasher.update(w.as_bytes());
    }
    format!("{:x}", hasher.finalize())
}

async fn post_lan_json(
    cfg: &ShellSettings,
    path: &str,
    body: &serde_json::Value,
    timeout_ms: u64,
) -> Result<serde_json::Value, String> {
    let Some(base) = lan_vault_base_url(cfg) else {
        return Err("Chỉ cho phép bàn giao Zalo khi địa chỉ NUC nằm trong mạng LAN nội bộ".into());
    };
    let Some(token) = load_vault_token() else {
        return Err("Chưa có tệp khoá nuc-vault.token".into());
    };
    let client = reqwest::Client::builder()
        .timeout(Duration::from_millis(timeout_ms))
        .build()
        .map_err(|e| format!("HTTP client lỗi: {e}"))?;
    let payload = serde_json::to_string(body).unwrap_or_else(|_| "{}".to_string());
    let resp = client
        .post(format!("{base}{path}"))
        .bearer_auth(&token)
        .header("content-type", "application/json")
        .body(payload)
        .send()
        .await
        .map_err(|e| format!("Không kết nối được NUC LAN: {e}"))?;
    if !resp.status().is_success() {
        return Err(format!("NUC trả HTTP {}", resp.status()));
    }
    resp.json::<serde_json::Value>()
        .await
        .map_err(|e| format!("Phản hồi NUC không hợp lệ: {e}"))
}

#[derive(Deserialize)]
struct VaultRecalledEntry {
    msg: line_app::LineMessage,
    #[serde(default)]
    has_cached_image: bool,
}

#[derive(Deserialize, Default)]
struct VaultRecalledResponse {
    #[serde(default)]
    items: Vec<VaultRecalledEntry>,
}

pub fn token_file_path() -> Option<PathBuf> {
    zalo_app::default_data_dir()
        .ok()
        .map(|d| d.join("nuc-vault.token"))
}

pub fn load_vault_token() -> Option<String> {
    let p = token_file_path()?;
    let raw = std::fs::read_to_string(p).ok()?;
    let tok = raw.trim().to_string();
    if tok.len() >= 16 {
        Some(tok)
    } else {
        None
    }
}

fn candidate_base_urls(cfg: &ShellSettings) -> Vec<String> {
    let mut out = Vec::new();
    let primary = cfg.nuc_vault_url.trim().trim_end_matches('/');
    if !primary.is_empty() {
        out.push(primary.to_string());
    }
    let fallback = cfg.nuc_vault_fallback_url.trim().trim_end_matches('/');
    if !fallback.is_empty() && !out.iter().any(|u| u == fallback) {
        out.push(fallback.to_string());
    }
    out
}

fn build_http_client(timeout_secs: u64) -> Result<reqwest::Client, String> {
    reqwest::Client::builder()
        .timeout(Duration::from_secs(timeout_secs))
        .build()
        .map_err(|e| format!("Lỗi khởi tạo HTTP client NUC Vault: {e}"))
}

async fn request_vault_json(
    cfg: &ShellSettings,
    method: reqwest::Method,
    path: &str,
    timeout_secs: u64,
) -> Result<(String, serde_json::Value), String> {
    let token = load_vault_token().ok_or_else(|| {
        "Chưa có tệp khoá kết nối nuc-vault.token trong thư mục dữ liệu DPChat".to_string()
    })?;
    let urls = candidate_base_urls(cfg);
    if urls.is_empty() {
        return Err("Chưa cấu hình địa chỉ máy chủ Intel NUC".into());
    }
    let client = build_http_client(timeout_secs)?;
    let mut last_err = String::new();
    for base in urls {
        let full = format!("{base}{path}");
        let resp = client
            .request(method.clone(), &full)
            .bearer_auth(&token)
            .send()
            .await;
        match resp {
            Ok(r) if r.status().is_success() => {
                let val = r
                    .json::<serde_json::Value>()
                    .await
                    .map_err(|e| format!("Phản hồi JSON NUC không hợp lệ: {e}"))?;
                return Ok((base, val));
            }
            Ok(r) => {
                last_err = format!("NUC Vault trả HTTP {}", r.status());
            }
            Err(e) => {
                last_err = format!("Không kết nối được {base}: {e}");
            }
        }
    }
    Err(last_err)
}

async fn request_vault_post_json(
    cfg: &ShellSettings,
    path: &str,
    body: &serde_json::Value,
    timeout_secs: u64,
) -> Result<(String, serde_json::Value), String> {
    let token = load_vault_token().ok_or_else(|| {
        "Chưa có tệp khoá kết nối nuc-vault.token trong thư mục dữ liệu DPChat".to_string()
    })?;
    let urls = candidate_base_urls(cfg);
    if urls.is_empty() {
        return Err("Chưa cấu hình địa chỉ máy chủ Intel NUC".into());
    }
    let client = build_http_client(timeout_secs)?;
    let payload = serde_json::to_string(body).unwrap_or_else(|_| "{}".to_string());
    let mut last_err = String::new();
    for base in urls {
        let full = format!("{base}{path}");
        let resp = client
            .post(&full)
            .bearer_auth(&token)
            .header("content-type", "application/json")
            .body(payload.clone())
            .send()
            .await;
        match resp {
            Ok(r) if r.status().is_success() => {
                let val = r
                    .json::<serde_json::Value>()
                    .await
                    .map_err(|e| format!("Phản hồi JSON NUC không hợp lệ: {e}"))?;
                return Ok((base, val));
            }
            Ok(r) => {
                let status = r.status();
                let err_msg = r
                    .json::<serde_json::Value>()
                    .await
                    .ok()
                    .and_then(|v| v.get("error").and_then(|x| x.as_str()).map(str::to_string))
                    .unwrap_or_else(|| format!("NUC Vault trả HTTP {status}"));
                last_err = err_msg;
            }
            Err(e) => {
                last_err = format!("Không kết nối được {base}: {e}");
            }
        }
    }
    Err(last_err)
}

fn sanitize_id(s: &str) -> String {
    let cleaned: String = s
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                c
            } else {
                '_'
            }
        })
        .take(64)
        .collect();
    if cleaned.is_empty() {
        "item".into()
    } else {
        cleaned
    }
}

/// Kiểm tra trạng thái Trạm lưu tin 24/7 trên Intel NUC (chạy hoàn toàn ở nền).
pub fn refresh_status(store: Entity<AppStore>, cx: &mut App) {
    let cfg = store.read(cx).shell_settings.clone();
    store.update(cx, |s, cx| {
        s.nuc_vault.checking = true;
        cx.notify();
    });
    cx.spawn(async move |cx: &mut AsyncApp| {
        let cfg_sync = cfg.clone();
        let res = spawn_bg(async move {
            let (_base, val) =
                request_vault_json(&cfg, reqwest::Method::GET, "/api/v1/status", 3).await?;
            let st: VaultStatusPayload = serde_json::from_value(val)
                .map_err(|e| format!("Lỗi đọc trạng thái NUC: {e}"))?;
            // Nếu NUC có cấu hình API Telegram, tự đồng bộ ngầm về PC (hỗ trợ xoay đổi từ xa)
            let tg_api_synced = if st.tg_api_configured {
                sync_tg_api_from_nuc_bg(&cfg_sync, false).await.ok().flatten()
            } else {
                None
            };
            Ok::<_, String>((st, tg_api_synced))
        })
        .await;
        let _ = cx.update(|cx| {
            store.update(cx, |s, cx| {
                s.nuc_vault.checking = false;
                match res {
                    Ok(Ok((st, tg_api_synced))) => {
                        s.nuc_vault.online = true;
                        s.nuc_vault.version = st.version;
                        s.nuc_vault.uptime_secs = st.uptime_secs;
                        s.nuc_vault.line_logged_in = st.line_logged_in;
                        s.nuc_vault.line_name = st.line_name;
                        s.nuc_vault.line_mid = st.line_mid;
                        s.nuc_vault.line_has_e2ee = st.line_has_e2ee;
                        s.nuc_vault.line_conversations_count = st.line_conversations_count;
                        s.nuc_vault.line_recalled_count = st.line_recalled_count;
                        s.nuc_vault.qr_status = st.qr.status;
                        s.nuc_vault.qr_png_b64 = st.qr.qr_png_b64;
                        s.nuc_vault.qr_pin = st.qr.pin;
                        s.nuc_vault.qr_msg = st.qr.message;
                        s.nuc_vault.zalo_handover_ready = st.zalo_handover_ready;
                        s.nuc_vault.zalo_mode = st.zalo_mode;
                        s.nuc_vault.zalo_uid = st.zalo_uid;
                        s.nuc_vault.zalo_has_session = st.zalo_has_session;
                        s.nuc_vault.zalo_ws_connected = st.zalo_ws_connected;
                        s.nuc_vault.zalo_recalled_count = st.zalo_recalled_count;
                        s.nuc_vault.zalo_cached_count = st.zalo_cached_count;
                        s.nuc_vault.zalo_last_error = st.zalo_last_error;
                        s.nuc_vault.tg_vault_ready = st.tg_vault_ready;
                        s.nuc_vault.tg_api_configured = st.tg_api_configured;
                        s.nuc_vault.tg_logged_in = st.tg_logged_in;
                        s.nuc_vault.tg_name = st.tg_name;
                        s.nuc_vault.tg_username = st.tg_username;
                        s.nuc_vault.tg_deleted_count = st.tg_deleted_count;
                        s.nuc_vault.tg_qr_status = st.tg_qr.status;
                        s.nuc_vault.tg_qr_png_b64 = st.tg_qr.qr_png_b64;
                        s.nuc_vault.tg_qr_hint = st.tg_qr.hint;
                        s.nuc_vault.tg_qr_msg = st.tg_qr.message;
                        s.nuc_vault.tg_last_error = st.tg_last_error;
                        s.nuc_vault.last_error.clear();
                        if let Some((_updated, eff_cfg)) = tg_api_synced {
                            s.tg_api_configured = true;
                            s.tg_api_id = eff_cfg.api_id;
                        }
                    }
                    Ok(Err(err)) => {
                        s.nuc_vault.online = false;
                        s.nuc_vault.last_error = err;
                    }
                    Err(e) => {
                        s.nuc_vault.online = false;
                        s.nuc_vault.last_error = format!("Lỗi kiểm tra NUC: {e}");
                    }
                }
                cx.notify();
            });
        });
    })
    .detach();
}

/// Khởi tạo mã QR đăng nhập LINE riêng cho Intel NUC (`DESKTOPMAC`) và tự poll trạng thái PIN/hoàn tất.
pub fn start_nuc_line_qr(store: Entity<AppStore>, cx: &mut App) {
    let gen = NUC_QR_POLL_GEN.fetch_add(1, Ordering::AcqRel) + 1;
    let cfg = store.read(cx).shell_settings.clone();
    store.update(cx, |s, cx| {
        s.nuc_vault.qr_status = "qr".into();
        s.nuc_vault.qr_pin.clear();
        s.nuc_vault.qr_msg = "Đang tạo mã QR LINE trên máy chủ Intel NUC…".into();
        s.nuc_vault.last_error.clear();
        cx.notify();
    });
    cx.spawn(async move |cx: &mut AsyncApp| {
        let cfg_start = cfg.clone();
        let start_res = spawn_bg(async move {
            request_vault_json(&cfg_start, reqwest::Method::POST, "/api/v1/line/qr/start", 8).await
        })
        .await;
        match start_res {
            Ok(Ok((_base, val))) => {
                if let Some(qval) = val.get("qr").cloned() {
                    if let Ok(q) = serde_json::from_value::<VaultQrPayload>(qval) {
                        let _ = cx.update(|cx| {
                            store.update(cx, |s, cx| {
                                s.nuc_vault.online = true;
                                s.nuc_vault.qr_status = q.status;
                                s.nuc_vault.qr_png_b64 = q.qr_png_b64;
                                s.nuc_vault.qr_pin = q.pin;
                                s.nuc_vault.qr_msg = q.message;
                                cx.notify();
                            });
                        });
                    }
                }
            }
            Ok(Err(err)) => {
                let _ = cx.update(|cx| {
                    store.update(cx, |s, cx| {
                        s.nuc_vault.qr_status = "error".into();
                        s.nuc_vault.qr_msg = err;
                        cx.notify();
                    });
                });
                return;
            }
            Err(e) => {
                let _ = cx.update(|cx| {
                    store.update(cx, |s, cx| {
                        s.nuc_vault.qr_status = "error".into();
                        s.nuc_vault.qr_msg = format!("Lỗi gọi NUC: {e}");
                        cx.notify();
                    });
                });
                return;
            }
        }

        // Vòng poll nhẹ trạng thái QR/PIN trên NUC tối đa ~3 phút
        for _ in 0..120 {
            if NUC_QR_POLL_GEN.load(Ordering::Acquire) != gen {
                return;
            }
            cx.background_executor()
                .timer(Duration::from_millis(1500))
                .await;
            if NUC_QR_POLL_GEN.load(Ordering::Acquire) != gen {
                return;
            }
            let cfg_p = cfg.clone();
            let poll = spawn_bg(async move {
                let (_b, val) =
                    request_vault_json(&cfg_p, reqwest::Method::GET, "/api/v1/status", 4).await?;
                serde_json::from_value::<VaultStatusPayload>(val)
                    .map_err(|e| format!("Lỗi đọc JSON NUC: {e}"))
            })
            .await;
            if let Ok(Ok(st)) = poll {
                let done = matches!(st.qr.status.as_str(), "logged_in" | "error" | "idle")
                    || st.line_logged_in;
                let _ = cx.update(|cx| {
                    store.update(cx, |s, cx| {
                        s.nuc_vault.online = true;
                        s.nuc_vault.line_logged_in = st.line_logged_in;
                        s.nuc_vault.line_name = st.line_name.clone();
                        s.nuc_vault.line_mid = st.line_mid;
                        s.nuc_vault.line_has_e2ee = st.line_has_e2ee;
                        s.nuc_vault.line_conversations_count = st.line_conversations_count;
                        s.nuc_vault.line_recalled_count = st.line_recalled_count;
                        s.nuc_vault.qr_status = st.qr.status;
                        s.nuc_vault.qr_png_b64 = st.qr.qr_png_b64;
                        s.nuc_vault.qr_pin = st.qr.pin;
                        s.nuc_vault.qr_msg = st.qr.message;
                        if st.line_logged_in {
                            s.show_toast(
                                format!(
                                    "Đã kích hoạt Trạm NUC 24/7 cho LINE ({})",
                                    st.line_name
                                ),
                                false,
                                cx,
                            );
                        }
                        cx.notify();
                    });
                });
                if done {
                    return;
                }
            }
        }
    })
    .detach();
}

pub fn cancel_nuc_line_qr(store: Entity<AppStore>, cx: &mut App) {
    NUC_QR_POLL_GEN.fetch_add(1, Ordering::AcqRel);
    let cfg = store.read(cx).shell_settings.clone();
    store.update(cx, |s, cx| {
        s.nuc_vault.qr_status = "idle".into();
        s.nuc_vault.qr_png_b64.clear();
        s.nuc_vault.qr_pin.clear();
        s.nuc_vault.qr_msg.clear();
        cx.notify();
    });
    cx.spawn(async move |_cx: &mut AsyncApp| {
        let _ = spawn_bg(async move {
            let _ = request_vault_json(&cfg, reqwest::Method::POST, "/api/v1/line/qr/cancel", 3)
                .await;
        })
        .await;
    })
    .detach();
}

pub fn logout_nuc_line(store: Entity<AppStore>, cx: &mut App) {
    NUC_QR_POLL_GEN.fetch_add(1, Ordering::AcqRel);
    let cfg = store.read(cx).shell_settings.clone();
    cx.spawn(async move |cx: &mut AsyncApp| {
        let res = spawn_bg(async move {
            request_vault_json(&cfg, reqwest::Method::POST, "/api/v1/line/logout", 4).await
        })
        .await;
        let _ = cx.update(|cx| {
            store.update(cx, |s, cx| match res {
                Ok(Ok(_)) => {
                    s.nuc_vault.line_logged_in = false;
                    s.nuc_vault.line_name.clear();
                    s.nuc_vault.line_mid.clear();
                    s.nuc_vault.line_has_e2ee = false;
                    s.nuc_vault.qr_status = "idle".into();
                    s.nuc_vault.qr_png_b64.clear();
                    s.nuc_vault.qr_pin.clear();
                    s.show_toast(
                        "Đã ngắt phiên LINE trên NUC (kho tin thu hồi đã lưu vẫn được giữ)",
                        false,
                        cx,
                    );
                    cx.notify();
                }
                Ok(Err(err)) => s.show_toast(err, true, cx),
                Err(e) => s.show_toast(format!("Lỗi ngắt phiên NUC: {e}"), true, cx),
            });
        });
    })
    .detach();
}

/// Tác vụ nền (0ms khoá UI): kéo toàn bộ tin nhắn thu hồi & ảnh gốc mà NUC bắt được
/// trong lúc PC tắt máy và hợp nhất vào `line.db` + `media-cache` trên PC.
pub async fn pull_recalled_from_nuc_bg(
    cfg: &ShellSettings,
) -> Result<NucVaultPullResult, String> {
    if !cfg.nuc_vault_enabled {
        return Ok(NucVaultPullResult::default());
    }
    if load_vault_token().is_none() {
        return Ok(NucVaultPullResult::default());
    }
    let (base_url, val) = request_vault_json(
        cfg,
        reqwest::Method::GET,
        "/api/v1/line/recalled?since=0&limit=300",
        5,
    )
    .await?;
    let parsed: VaultRecalledResponse = serde_json::from_value(val)
        .map_err(|e| format!("Lỗi đọc danh sách tin thu hồi từ NUC: {e}"))?;

    let core = line_actions::line_core();
    let token = load_vault_token().unwrap_or_default();
    let media_dir = core.line_dir.join("media-cache");
    let _ = std::fs::create_dir_all(&media_dir);
    let client = build_http_client(10)?;

    let mut result = NucVaultPullResult {
        total_from_nuc: parsed.items.len(),
        merged_count: 0,
        images_downloaded: 0,
    };

    for entry in parsed.items {
        if core.upsert_recalled_from_vault(&entry.msg) {
            result.merged_count += 1;
        }
        if entry.has_cached_image {
            let clean = sanitize_id(&entry.msg.id);
            let local_img = media_dir.join(format!("img_{clean}.jpg"));
            if !local_img.is_file() {
                let media_url = format!("{base_url}/api/v1/line/media/{clean}");
                if let Ok(resp) = client.get(&media_url).bearer_auth(&token).send().await {
                    if resp.status().is_success() {
                        if let Ok(bytes) = resp.bytes().await {
                            if !bytes.is_empty() && std::fs::write(&local_img, &bytes).is_ok() {
                                result.images_downloaded += 1;
                            }
                        }
                    }
                }
            }
        }
    }
    Ok(result)
}

/// Kéo im lặng các tin nhắn thu hồi từ NUC ở nền (không hiện toast phiền), dùng khi bấm vào Tab 4 LINE.
pub fn pull_recalled_silent(store: Entity<AppStore>, cx: &mut App) {
    let cfg = store.read(cx).shell_settings.clone();
    if !cfg.nuc_vault_enabled || load_vault_token().is_none() {
        return;
    }
    cx.spawn(async move |cx: &mut AsyncApp| {
        let res = spawn_bg(async move {
            let _ = pull_recalled_from_nuc_bg(&cfg).await;
            let core = line_actions::line_core();
            let (rc, tc) = core.recalled_and_trash_counts();
            let recalled = core.list_recalled_messages(200);
            let trashed = core.list_trashed_messages(200);
            (rc, tc, recalled, trashed)
        })
        .await;
        if let Ok((rc, tc, recalled, trashed)) = res {
            let _ = cx.update(|cx| {
                store.update(cx, |s, cx| {
                    s.line_recalled_count = rc;
                    s.line_trash_count = tc;
                    s.line_recalled_msgs = recalled;
                    s.line_trashed_msgs = trashed;
                    cx.notify();
                });
            });
        }
    })
    .detach();
}

/// Người dùng bấm nút "Kéo tin thu hồi từ NUC ngay" trong Cài đặt.
pub fn pull_recalled_now(store: Entity<AppStore>, cx: &mut App) {
    let cfg = store.read(cx).shell_settings.clone();
    store.update(cx, |s, cx| {
        s.nuc_vault.pulling = true;
        cx.notify();
    });
    cx.spawn(async move |cx: &mut AsyncApp| {
        let res = spawn_bg(async move {
            let pull = pull_recalled_from_nuc_bg(&cfg).await?;
            let core = line_actions::line_core();
            let (rc, tc) = core.recalled_and_trash_counts();
            let recalled = core.list_recalled_messages(200);
            let trashed = core.list_trashed_messages(200);
            Ok::<_, String>((pull, rc, tc, recalled, trashed))
        })
        .await;
        let _ = cx.update(|cx| {
            store.update(cx, |s, cx| {
                s.nuc_vault.pulling = false;
                match res {
                    Ok(Ok((pull, rc, tc, recalled, trashed))) => {
                        s.nuc_vault.online = true;
                        s.line_recalled_count = rc;
                        s.line_trash_count = tc;
                        s.line_recalled_msgs = recalled;
                        s.line_trashed_msgs = trashed;
                        s.show_toast(
                            format!(
                                "Đã kéo từ NUC: {} tin thu hồi ({} ảnh gốc)",
                                pull.total_from_nuc, pull.images_downloaded
                            ),
                            false,
                            cx,
                        );
                    }
                    Ok(Err(err)) => {
                        s.nuc_vault.last_error = err.clone();
                        s.show_toast(err, true, cx);
                    }
                    Err(e) => s.show_toast(format!("Lỗi kéo dữ liệu NUC: {e}"), true, cx),
                }
                cx.notify();
            });
        });
    })
    .detach();
}

/// Gọi TRƯỚC KHI `api::restore()` mở WebSocket Zalo trên PC:
/// Buộc NUC (trên mạng LAN) ngắt ngay WebSocket Zalo nếu đang trực gác để tuyệt đối không đá phiên.
pub async fn zalo_handover_to_pc_bg(cfg: &ShellSettings) {
    if !cfg.nuc_vault_enabled || !cfg.nuc_vault_zalo_enabled {
        return;
    }
    if lan_vault_base_url(cfg).is_none() || load_vault_token().is_none() {
        return;
    }
    let body = serde_json::json!({ "enabled": true });
    let _ = post_lan_json(cfg, "/api/v1/zalo/handover-to-pc", &body, 600).await;
}

/// Gửi lệnh bàn giao ca gác Zalo sang NUC khi người dùng thoát hẳn DPChat (sau khi đã `stop_live_now()`).
/// Chạy đồng bộ ngắn tối đa ~900ms trong mạng LAN (<15ms thực tế) để không làm chậm thoát app.
pub fn handover_zalo_to_nuc_on_quit(cfg: ShellSettings) {
    if !cfg.nuc_vault_enabled || !cfg.nuc_vault_zalo_enabled {
        return;
    }
    let Some(token) = load_vault_token() else {
        return;
    };
    if lan_vault_base_url(&cfg).is_none() {
        return;
    }
    let Some((uid, cookies, zpw_ws)) = api::export_zalo_vault_session() else {
        return;
    };
    let Ok(enc) = encrypt_zalo_session_for_nuc(&token, &uid, &cookies, &zpw_ws) else {
        return;
    };
    let body = serde_json::json!({ "session_enc": enc });
    let _ = std::thread::spawn(move || {
        if let Ok(rt) = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
        {
            let _ = rt.block_on(post_lan_json(&cfg, "/api/v1/zalo/handover-to-nuc", &body, 900));
        }
    })
    .join();
}

/// Vòng nhịp tim Zalo 15 giây/lần qua mạng LAN khi PC đang mở DPChat:
/// - Giữ NUC ở trạng thái `Standby` (không mở WS Zalo).
/// - Tự mã hoá và cập nhật phiên Zalo mới nhất sang NUC khi mới đăng nhập hoặc đổi tài khoản.
pub fn start_zalo_heartbeat_loop(store: Entity<AppStore>, cx: &mut App) {
    if ZALO_HB_STARTED.swap(true, Ordering::AcqRel) {
        return;
    }
    cx.spawn(async move |cx: &mut AsyncApp| {
        let mut first = true;
        loop {
            if !first {
                cx.background_executor()
                    .timer(Duration::from_secs(15))
                    .await;
            }
            first = false;
            let (logged_in, cfg) = store.read_with(cx, |s, _| {
                (s.logged_in, s.shell_settings.clone())
            });
            if !logged_in || !cfg.nuc_vault_enabled || !cfg.nuc_vault_zalo_enabled {
                continue;
            }
            if lan_vault_base_url(&cfg).is_none() {
                continue;
            }
            let hb_res = spawn_bg(async move {
                let Some(token) = load_vault_token() else {
                    return None;
                };
                let mut body = serde_json::json!({ "enabled": true });
                let mut pending_fp: Option<String> = None;
                if let Some((uid, cookies, zpw_ws)) = api::export_zalo_vault_session() {
                    let fp = compute_session_fingerprint(&uid, &cookies, &zpw_ws);
                    let need_send = last_sent_zalo_session_hash()
                        .lock()
                        .map(|g| *g != fp)
                        .unwrap_or(true);
                    if need_send {
                        if let Ok(enc) = encrypt_zalo_session_for_nuc(&token, &uid, &cookies, &zpw_ws)
                        {
                            body["session_enc"] = serde_json::Value::String(enc);
                            pending_fp = Some(fp);
                        }
                    }
                }
                match post_lan_json(&cfg, "/api/v1/zalo/heartbeat", &body, 2500).await {
                    Ok(val) => {
                        let has_sess = val
                            .pointer("/zalo/has_session")
                            .and_then(|x| x.as_bool())
                            .unwrap_or(false);
                        let mode = val
                            .pointer("/zalo/mode")
                            .and_then(|x| x.as_str())
                            .unwrap_or("")
                            .to_string();
                        if !has_sess || mode == "expired" {
                            if let Ok(mut g) = last_sent_zalo_session_hash().lock() {
                                g.clear();
                            }
                        } else if let Some(fp) = pending_fp {
                            if let Ok(mut g) = last_sent_zalo_session_hash().lock() {
                                *g = fp;
                            }
                        }
                        Some(val)
                    }
                    Err(_) => None,
                }
            })
            .await;

            if let Ok(Some(val)) = hb_res {
                if let Some(z) = val.get("zalo") {
                    let mode = z.get("mode").and_then(|x| x.as_str()).unwrap_or("").to_string();
                    let uid = z.get("uid").and_then(|x| x.as_str()).unwrap_or("").to_string();
                    let has_session = z.get("has_session").and_then(|x| x.as_bool()).unwrap_or(false);
                    let ws_connected = z.get("ws_connected").and_then(|x| x.as_bool()).unwrap_or(false);
                    let recalled_count = z.get("recalled_count").and_then(|x| x.as_i64()).unwrap_or(0);
                    let cached_count = z.get("cached_count").and_then(|x| x.as_i64()).unwrap_or(0);
                    let last_error = z.get("last_error").and_then(|x| x.as_str()).unwrap_or("").to_string();
                    let _ = cx.update(|cx| {
                        store.update(cx, |s, cx| {
                            s.nuc_vault.online = true;
                            s.nuc_vault.zalo_handover_ready = true;
                            s.nuc_vault.zalo_mode = mode;
                            s.nuc_vault.zalo_uid = uid;
                            s.nuc_vault.zalo_has_session = has_session;
                            s.nuc_vault.zalo_ws_connected = ws_connected;
                            s.nuc_vault.zalo_recalled_count = recalled_count;
                            s.nuc_vault.zalo_cached_count = cached_count;
                            s.nuc_vault.zalo_last_error = last_error;
                            cx.notify();
                        });
                    });
                }
            }
        }
    })
    .detach();
}

/// Dừng trực Zalo trên NUC (xoá phiên mã hoá lưu trên NUC, giữ nguyên 100% kho tin thu hồi).
pub fn stop_nuc_zalo(store: Entity<AppStore>, cx: &mut App) {
    let cfg = store.read(cx).shell_settings.clone();
    if let Ok(mut g) = last_sent_zalo_session_hash().lock() {
        g.clear();
    }
    cx.spawn(async move |cx: &mut AsyncApp| {
        let res = spawn_bg(async move {
            request_vault_json(&cfg, reqwest::Method::POST, "/api/v1/zalo/stop", 4).await
        })
        .await;
        let _ = cx.update(|cx| {
            store.update(cx, |s, cx| match res {
                Ok(Ok(_)) => {
                    s.nuc_vault.zalo_mode = "disabled".into();
                    s.nuc_vault.zalo_has_session = false;
                    s.nuc_vault.zalo_ws_connected = false;
                    s.nuc_vault.zalo_last_error.clear();
                    s.show_toast(
                        "Đã dừng trực Zalo trên Intel NUC (kho tin thu hồi vẫn được giữ)",
                        false,
                        cx,
                    );
                    cx.notify();
                }
                Ok(Err(err)) => s.show_toast(err, true, cx),
                Err(e) => s.show_toast(format!("Lỗi dừng trực Zalo NUC: {e}"), true, cx),
            });
        });
    })
    .detach();
}

/// Kéo toàn bộ tin thu hồi Zalo & ảnh gốc từ Trạm Intel NUC 24/7 và hợp nhất vào SQLite Zalo trên PC.
pub async fn pull_zalo_recalled_from_nuc_bg(
    cfg: &ShellSettings,
) -> Result<NucVaultPullResult, String> {
    if !cfg.nuc_vault_enabled {
        return Ok(NucVaultPullResult::default());
    }
    if load_vault_token().is_none() {
        return Ok(NucVaultPullResult::default());
    }
    let (base_url, val) = request_vault_json(
        cfg,
        reqwest::Method::GET,
        "/api/v1/zalo/recalled?since=0&limit=300",
        5,
    )
    .await?;
    let parsed: VaultZaloRecalledResponse = serde_json::from_value(val)
        .map_err(|e| format!("Lỗi đọc danh sách tin thu hồi Zalo từ NUC: {e}"))?;

    let token = load_vault_token().unwrap_or_default();
    let media_dir = zalo_app::default_data_dir()
        .ok()
        .map(|d| d.join("vault-zalo-media"));
    if let Some(ref md) = media_dir {
        let _ = std::fs::create_dir_all(md);
    }
    let client = build_http_client(10)?;

    let mut result = NucVaultPullResult {
        total_from_nuc: parsed.items.len(),
        merged_count: 0,
        images_downloaded: 0,
    };

    for entry in parsed.items {
        let mut orig_content = entry.orig_content.clone();
        if entry.has_cached_image {
            if let Some(ref md) = media_dir {
                let id_key = if !entry.msg_id.trim().is_empty() {
                    entry.msg_id.trim()
                } else {
                    entry.cli_msg_id.trim()
                };
                if !id_key.is_empty() {
                    let clean = sanitize_id(id_key);
                    let local_img = md.join(format!("img_{clean}.jpg"));
                    if !local_img.is_file() {
                        let media_url = format!("{base_url}/api/v1/zalo/media/{clean}");
                        if let Ok(resp) = client.get(&media_url).bearer_auth(&token).send().await {
                            if resp.status().is_success() {
                                if let Ok(bytes) = resp.bytes().await {
                                    if !bytes.is_empty() && std::fs::write(&local_img, &bytes).is_ok()
                                    {
                                        result.images_downloaded += 1;
                                    }
                                }
                            }
                        }
                    }
                    if local_img.is_file() {
                        let local_str = local_img.to_string_lossy().to_string();
                        if let Ok(mut obj) =
                            serde_json::from_str::<serde_json::Value>(&orig_content)
                        {
                            if let Some(map) = obj.as_object_mut() {
                                map.entry("local_path".to_string())
                                    .or_insert_with(|| serde_json::Value::String(local_str));
                                orig_content = obj.to_string();
                            }
                        } else {
                            orig_content = serde_json::json!({
                                "local_path": local_str,
                                "title": entry.orig_text,
                            })
                            .to_string();
                        }
                    }
                }
            }
        }
        let merged = tokio::task::spawn_blocking(move || {
            api::upsert_zalo_recalled_from_vault(
                &entry.thread_id,
                entry.mine,
                &entry.sender,
                &entry.sender_uid,
                entry.ts,
                &entry.msg_id,
                &entry.cli_msg_id,
                &entry.orig_type,
                &entry.orig_text,
                &orig_content,
            )
        })
        .await
        .unwrap_or(false);
        if merged {
            result.merged_count += 1;
        }
    }
    Ok(result)
}

/// Kéo im lặng tin thu hồi Zalo từ NUC ở nền và làm mới danh sách Tab 4 Zalo nếu có tin mới.
pub fn pull_zalo_recalled_silent(store: Entity<AppStore>, cx: &mut App) {
    let (logged_in, cfg) = store.read(cx).logged_in_and_cfg();
    if !logged_in || !cfg.nuc_vault_enabled || load_vault_token().is_none() {
        return;
    }
    cx.spawn(async move |cx: &mut AsyncApp| {
        let res = spawn_bg(async move { pull_zalo_recalled_from_nuc_bg(&cfg).await }).await;
        if let Ok(Ok(pull)) = res {
            if pull.merged_count > 0 {
                let _ = cx.update(|cx| {
                    chat_actions::load_recalled_page(store.clone(), true, cx);
                });
            }
        }
    })
    .detach();
}

/// Người dùng bấm "Kéo tin thu hồi Zalo từ NUC ngay" trong Cài đặt → Zalo.
pub fn pull_zalo_recalled_now(store: Entity<AppStore>, cx: &mut App) {
    let cfg = store.read(cx).shell_settings.clone();
    store.update(cx, |s, cx| {
        s.nuc_vault.zalo_pulling = true;
        cx.notify();
    });
    cx.spawn(async move |cx: &mut AsyncApp| {
        let res = spawn_bg(async move { pull_zalo_recalled_from_nuc_bg(&cfg).await }).await;
        let _ = cx.update(|cx| {
            let mut need_reload = false;
            store.update(cx, |s, cx| {
                s.nuc_vault.zalo_pulling = false;
                match res {
                    Ok(Ok(pull)) => {
                        s.nuc_vault.online = true;
                        s.nuc_vault.zalo_recalled_count = pull.total_from_nuc as i64;
                        need_reload = pull.merged_count > 0;
                        s.show_toast(
                            format!(
                                "Đã kéo Zalo từ NUC: {} tin thu hồi ({} mới, {} ảnh gốc)",
                                pull.total_from_nuc, pull.merged_count, pull.images_downloaded
                            ),
                            false,
                            cx,
                        );
                    }
                    Ok(Err(err)) => {
                        s.nuc_vault.zalo_last_error = err.clone();
                        s.show_toast(err, true, cx);
                    }
                    Err(e) => s.show_toast(format!("Lỗi kéo Zalo NUC: {e}"), true, cx),
                }
                cx.notify();
            });
            if need_reload {
                chat_actions::load_recalled_page(store.clone(), true, cx);
            }
        });
    })
    .detach();
}

// ==================== TELEGRAM ANTI-DELETE 24/7 TRÊN INTEL NUC ====================

/// Khởi tạo mã QR đăng nhập Telegram 24/7 trên Intel NUC (tự đồng bộ API_ID/API_HASH từ PC sang NUC).
pub fn start_nuc_tg_qr(store: Entity<AppStore>, cx: &mut App) {
    let gen = NUC_TG_QR_POLL_GEN.fetch_add(1, Ordering::AcqRel) + 1;
    let cfg = store.read(cx).shell_settings.clone();
    store.update(cx, |s, cx| {
        s.nuc_vault.tg_qr_status = "qr".into();
        s.nuc_vault.tg_qr_hint.clear();
        s.nuc_vault.tg_qr_msg = "Đang đồng bộ API & tạo mã QR Telegram trên Intel NUC…".into();
        s.nuc_vault.tg_last_error.clear();
        cx.notify();
    });
    cx.spawn(async move |cx: &mut AsyncApp| {
        let cfg_start = cfg.clone();
        let start_res = spawn_bg(async move {
            // Đồng bộ API_ID & API_HASH từ PC sang NUC nếu PC đã cấu hình
            if let Some(api_cfg) = telegram_actions::tg_core().api_config() {
                let body = serde_json::json!({
                    "api_id": api_cfg.api_id,
                    "api_hash": api_cfg.api_hash,
                });
                let _ = request_vault_post_json(&cfg_start, "/api/v1/telegram/api-config", &body, 5)
                    .await;
            }
            request_vault_json(&cfg_start, reqwest::Method::POST, "/api/v1/telegram/qr/start", 8)
                .await
        })
        .await;
        match start_res {
            Ok(Ok((_base, val))) => {
                if let Some(qval) = val.get("qr").cloned() {
                    if let Ok(q) = serde_json::from_value::<VaultTgQrPayload>(qval) {
                        let _ = cx.update(|cx| {
                            store.update(cx, |s, cx| {
                                s.nuc_vault.online = true;
                                s.nuc_vault.tg_vault_ready = true;
                                s.nuc_vault.tg_qr_status = q.status;
                                s.nuc_vault.tg_qr_png_b64 = q.qr_png_b64;
                                s.nuc_vault.tg_qr_hint = q.hint;
                                s.nuc_vault.tg_qr_msg = q.message;
                                cx.notify();
                            });
                        });
                    }
                }
            }
            Ok(Err(err)) => {
                let _ = cx.update(|cx| {
                    store.update(cx, |s, cx| {
                        s.nuc_vault.tg_qr_status = "error".into();
                        s.nuc_vault.tg_qr_msg = err.clone();
                        s.nuc_vault.tg_last_error = err;
                        cx.notify();
                    });
                });
                return;
            }
            Err(e) => {
                let _ = cx.update(|cx| {
                    store.update(cx, |s, cx| {
                        s.nuc_vault.tg_qr_status = "error".into();
                        s.nuc_vault.tg_qr_msg = format!("Lỗi gọi NUC: {e}");
                        cx.notify();
                    });
                });
                return;
            }
        }

        // Poll nhẹ trạng thái QR / 2FA / hoàn tất trên NUC tối đa ~3 phút
        for _ in 0..120 {
            if NUC_TG_QR_POLL_GEN.load(Ordering::Acquire) != gen {
                return;
            }
            cx.background_executor()
                .timer(Duration::from_millis(1500))
                .await;
            if NUC_TG_QR_POLL_GEN.load(Ordering::Acquire) != gen {
                return;
            }
            let cfg_p = cfg.clone();
            let poll = spawn_bg(async move {
                let (_b, val) =
                    request_vault_json(&cfg_p, reqwest::Method::GET, "/api/v1/status", 4).await?;
                serde_json::from_value::<VaultStatusPayload>(val)
                    .map_err(|e| format!("Lỗi đọc JSON NUC: {e}"))
            })
            .await;
            if let Ok(Ok(st)) = poll {
                let done = matches!(st.tg_qr.status.as_str(), "logged_in" | "error" | "idle" | "2fa")
                    || st.tg_logged_in;
                let _ = cx.update(|cx| {
                    store.update(cx, |s, cx| {
                        s.nuc_vault.online = true;
                        s.nuc_vault.tg_vault_ready = st.tg_vault_ready;
                        s.nuc_vault.tg_api_configured = st.tg_api_configured;
                        s.nuc_vault.tg_logged_in = st.tg_logged_in;
                        s.nuc_vault.tg_name = st.tg_name.clone();
                        s.nuc_vault.tg_username = st.tg_username;
                        s.nuc_vault.tg_deleted_count = st.tg_deleted_count;
                        s.nuc_vault.tg_qr_status = st.tg_qr.status;
                        s.nuc_vault.tg_qr_png_b64 = st.tg_qr.qr_png_b64;
                        s.nuc_vault.tg_qr_hint = st.tg_qr.hint;
                        s.nuc_vault.tg_qr_msg = st.tg_qr.message;
                        if st.tg_logged_in {
                            s.show_toast(
                                format!("Đã kích hoạt Trạm NUC 24/7 cho Telegram ({})", st.tg_name),
                                false,
                                cx,
                            );
                        }
                        cx.notify();
                    });
                });
                if done {
                    return;
                }
            }
        }
    })
    .detach();
}

pub fn cancel_nuc_tg_qr(store: Entity<AppStore>, cx: &mut App) {
    NUC_TG_QR_POLL_GEN.fetch_add(1, Ordering::AcqRel);
    let cfg = store.read(cx).shell_settings.clone();
    store.update(cx, |s, cx| {
        s.nuc_vault.tg_qr_status = "idle".into();
        s.nuc_vault.tg_qr_png_b64.clear();
        s.nuc_vault.tg_qr_hint.clear();
        s.nuc_vault.tg_qr_msg.clear();
        cx.notify();
    });
    cx.spawn(async move |_cx: &mut AsyncApp| {
        let _ = spawn_bg(async move {
            let _ = request_vault_json(&cfg, reqwest::Method::POST, "/api/v1/telegram/qr/cancel", 3)
                .await;
        })
        .await;
    })
    .detach();
}

pub fn submit_nuc_tg_2fa(store: Entity<AppStore>, password: String, cx: &mut App) {
    let cfg = store.read(cx).shell_settings.clone();
    cx.spawn(async move |cx: &mut AsyncApp| {
        let res = spawn_bg(async move {
            let body = serde_json::json!({ "password": password });
            request_vault_post_json(&cfg, "/api/v1/telegram/2fa", &body, 8).await
        })
        .await;
        let _ = cx.update(|cx| {
            store.update(cx, |s, cx| match res {
                Ok(Ok(_)) => {
                    s.nuc_vault.tg_logged_in = true;
                    s.nuc_vault.tg_qr_status = "logged_in".into();
                    s.nuc_vault.tg_qr_png_b64.clear();
                    s.show_toast("Đã xác thực 2FA Telegram trên Intel NUC 24/7", false, cx);
                    cx.notify();
                }
                Ok(Err(err)) => {
                    s.nuc_vault.tg_qr_msg = err.clone();
                    s.show_toast(err, true, cx);
                    cx.notify();
                }
                Err(e) => s.show_toast(format!("Lỗi xác thực 2FA trên NUC: {e}"), true, cx),
            });
        });
        let _ = cx.update(|cx| refresh_status(store.clone(), cx));
    })
    .detach();
}

pub fn logout_nuc_tg(store: Entity<AppStore>, cx: &mut App) {
    NUC_TG_QR_POLL_GEN.fetch_add(1, Ordering::AcqRel);
    let cfg = store.read(cx).shell_settings.clone();
    cx.spawn(async move |cx: &mut AsyncApp| {
        let res = spawn_bg(async move {
            request_vault_json(&cfg, reqwest::Method::POST, "/api/v1/telegram/logout", 4).await
        })
        .await;
        let _ = cx.update(|cx| {
            store.update(cx, |s, cx| match res {
                Ok(Ok(_)) => {
                    s.nuc_vault.tg_logged_in = false;
                    s.nuc_vault.tg_name.clear();
                    s.nuc_vault.tg_username.clear();
                    s.nuc_vault.tg_qr_status = "idle".into();
                    s.nuc_vault.tg_qr_png_b64.clear();
                    s.show_toast(
                        "Đã ngắt phiên Telegram trên NUC (kho tin bị xoá đã lưu vẫn được giữ)",
                        false,
                        cx,
                    );
                    cx.notify();
                }
                Ok(Err(err)) => s.show_toast(err, true, cx),
                Err(e) => s.show_toast(format!("Lỗi ngắt Telegram NUC: {e}"), true, cx),
            });
        });
    })
    .detach();
}

/// Kéo toàn bộ tin nhắn bị xoá / sửa & ảnh `.jpg` của Telegram từ Trạm Intel NUC 24/7 về SQLite PC.
pub async fn pull_tg_deleted_from_nuc_bg(
    cfg: &ShellSettings,
) -> Result<NucVaultPullResult, String> {
    if !cfg.nuc_vault_enabled || load_vault_token().is_none() {
        return Ok(NucVaultPullResult::default());
    }
    let (base_url, val) = request_vault_json(
        cfg,
        reqwest::Method::GET,
        "/api/v1/telegram/deleted?since=0&limit=300",
        5,
    )
    .await?;
    let parsed: VaultTgDeletedResponse = serde_json::from_value(val)
        .map_err(|e| format!("Lỗi đọc danh sách tin xoá Telegram từ NUC: {e}"))?;

    let core = telegram_actions::tg_core();
    let token = load_vault_token().unwrap_or_default();
    let client = build_http_client(10)?;

    let mut result = NucVaultPullResult {
        total_from_nuc: parsed.items.len(),
        merged_count: 0,
        images_downloaded: 0,
    };

    for mut entry in parsed.items {
        if entry.has_cached_image {
            let local_img = core.media_file_path(entry.msg.peer_id, entry.msg.msg_id, "jpg");
            if !local_img.is_file() {
                let media_url = format!(
                    "{base_url}/api/v1/telegram/media/{}_{}",
                    entry.msg.peer_id, entry.msg.msg_id
                );
                if let Ok(resp) = client.get(&media_url).bearer_auth(&token).send().await {
                    if resp.status().is_success() {
                        if let Ok(bytes) = resp.bytes().await {
                            if !bytes.is_empty() && std::fs::write(&local_img, &bytes).is_ok() {
                                result.images_downloaded += 1;
                            }
                        }
                    }
                }
            }
            if local_img.is_file() {
                entry.msg.media_path = local_img.to_string_lossy().to_string();
            }
        }
        if core.db.upsert_deleted_from_vault(&entry.msg) {
            result.merged_count += 1;
        }
    }
    Ok(result)
}

pub fn pull_tg_deleted_silent(store: Entity<AppStore>, cx: &mut App) {
    let cfg = store.read(cx).shell_settings.clone();
    if !cfg.nuc_vault_enabled || load_vault_token().is_none() {
        return;
    }
    cx.spawn(async move |cx: &mut AsyncApp| {
        let res = spawn_bg(async move {
            let _ = pull_tg_deleted_from_nuc_bg(&cfg).await;
            let c = telegram_actions::tg_core();
            let (del_cnt, tr_cnt) = c.db.deleted_and_trash_counts();
            let deleted = c.db.list_deleted_messages(200);
            let trashed = c.db.list_trashed_messages(200);
            (del_cnt, tr_cnt, deleted, trashed)
        })
        .await;
        if let Ok((del_cnt, tr_cnt, deleted, trashed)) = res {
            let _ = cx.update(|cx| {
                store.update(cx, |s, cx| {
                    s.tg_deleted_count = del_cnt;
                    s.tg_trash_count = tr_cnt;
                    s.tg_deleted_msgs = deleted;
                    s.tg_trashed_msgs = trashed;
                    cx.notify();
                });
            });
        }
    })
    .detach();
}

pub fn pull_tg_deleted_now(store: Entity<AppStore>, cx: &mut App) {
    let cfg = store.read(cx).shell_settings.clone();
    store.update(cx, |s, cx| {
        s.nuc_vault.tg_pulling = true;
        cx.notify();
    });
    cx.spawn(async move |cx: &mut AsyncApp| {
        let res = spawn_bg(async move {
            let pull = pull_tg_deleted_from_nuc_bg(&cfg).await?;
            let c = telegram_actions::tg_core();
            let (del_cnt, tr_cnt) = c.db.deleted_and_trash_counts();
            let deleted = c.db.list_deleted_messages(200);
            let trashed = c.db.list_trashed_messages(200);
            Ok::<_, String>((pull, del_cnt, tr_cnt, deleted, trashed))
        })
        .await;
        let _ = cx.update(|cx| {
            store.update(cx, |s, cx| {
                s.nuc_vault.tg_pulling = false;
                match res {
                    Ok(Ok((pull, del_cnt, tr_cnt, deleted, trashed))) => {
                        s.nuc_vault.online = true;
                        s.nuc_vault.tg_deleted_count = del_cnt;
                        s.tg_deleted_count = del_cnt;
                        s.tg_trash_count = tr_cnt;
                        s.tg_deleted_msgs = deleted;
                        s.tg_trashed_msgs = trashed;
                        s.show_toast(
                            format!(
                                "Đã kéo Telegram từ NUC: {} tin bị xoá/sửa ({} ảnh gốc)",
                                pull.total_from_nuc, pull.images_downloaded
                            ),
                            false,
                            cx,
                        );
                    }
                    Ok(Err(err)) => {
                        s.nuc_vault.tg_last_error = err.clone();
                        s.show_toast(err, true, cx);
                    }
                    Err(e) => s.show_toast(format!("Lỗi kéo Telegram NUC: {e}"), true, cx),
                }
                cx.notify();
            });
        });
    })
    .detach();
}

/// Gửi lịch hẹn 24/7 lên Trạm Intel NUC (`POST /api/v1/schedule/add`), trả về `job.id`.
pub async fn add_scheduled_job_bg(
    cfg: &ShellSettings,
    platform: &str,
    target_id: &str,
    target_name: &str,
    text: &str,
    send_at_ms: i64,
) -> Result<String, String> {
    let body = serde_json::json!({
        "platform": platform,
        "target_id": target_id,
        "target_name": target_name,
        "text": text,
        "send_at_ms": send_at_ms,
    });
    let (_, val) = request_vault_post_json(cfg, "/api/v1/schedule/add", &body, 8).await?;
    val.get("job")
        .and_then(|j| j.get("id"))
        .and_then(|x| x.as_str())
        .map(str::to_string)
        .ok_or_else(|| "Phản hồi hẹn giờ NUC không hợp lệ".to_string())
}

/// Kéo cấu hình `API_ID` / `API_HASH` Telegram từ Trạm Intel NUC (`GET /api/v1/telegram/api-config`)
/// để cấp dự phòng hoặc xoay đổi API từ xa mà không cần build lại `dpchat.exe`.
/// Trả `Ok(Some((updated, effective_cfg)))` nếu NUC có cấu hình hợp lệ.
pub async fn sync_tg_api_from_nuc_bg(
    cfg: &ShellSettings,
    force: bool,
) -> Result<Option<(bool, telegram_app::TelegramApiConfig)>, String> {
    if !force && (!cfg.nuc_vault_enabled || load_vault_token().is_none()) {
        return Ok(None);
    }
    let (_base, val) =
        request_vault_json(cfg, reqwest::Method::GET, "/api/v1/telegram/api-config", 4).await?;
    let payload: VaultTgApiConfigPayload = serde_json::from_value(val)
        .map_err(|e| format!("Lỗi đọc cấu hình Telegram API từ NUC: {e}"))?;
    if !payload.configured || payload.api_id <= 0 || payload.api_hash.trim().len() < 16 {
        return Ok(None);
    }
    let core = telegram_actions::tg_core();
    let updated = core.save_api_config_from_nuc(payload.api_id, &payload.api_hash, force)?;
    Ok(core.api_config().map(|eff| (updated, eff)))
}

/// Người dùng chủ động bấm "Đồng bộ API từ Trạm NUC" (áp dụng cặp API trên NUC xuống máy này và tạo QR ngay nếu chưa đăng nhập).
pub fn sync_tg_api_from_nuc_now(store: Entity<AppStore>, cx: &mut App) {
    let cfg = store.read(cx).shell_settings.clone();
    cx.spawn(async move |cx: &mut AsyncApp| {
        let res = spawn_bg(async move { sync_tg_api_from_nuc_bg(&cfg, true).await }).await;
        let _ = cx.update(|cx| {
            let mut should_start_qr = false;
            store.update(cx, |s, cx| {
                match res {
                    Ok(Ok(Some((_updated, eff_cfg)))) => {
                        s.nuc_vault.online = true;
                        s.nuc_vault.tg_api_configured = true;
                        s.tg_api_configured = true;
                        s.tg_api_id = eff_cfg.api_id;
                        s.show_toast(
                            format!("Đã đồng bộ API Telegram từ Trạm NUC (ID: {})!", eff_cfg.api_id),
                            false,
                            cx,
                        );
                        should_start_qr = !s.tg_logged_in && s.tg_auth_mode == 0;
                    }
                    Ok(Ok(None)) => {
                        s.show_toast(
                            "Trạm NUC chưa có cấu hình API Telegram riêng — đang giữ cấu hình hiện tại.",
                            true,
                            cx,
                        );
                    }
                    Ok(Err(err)) => s.show_toast(err, true, cx),
                    Err(e) => s.show_toast(format!("Lỗi đồng bộ API từ NUC: {e}"), true, cx),
                }
                cx.notify();
            });
            if should_start_qr {
                telegram_actions::start_qr_login(store.clone(), cx);
            }
        });
    })
    .detach();
}

/// Huỷ một lịch hẹn đang chờ trên Trạm Intel NUC (`POST /api/v1/schedule/cancel`).
pub async fn cancel_scheduled_job_bg(cfg: &ShellSettings, id: &str) -> Result<(), String> {
    let body = serde_json::json!({ "id": id });
    let _ = request_vault_post_json(cfg, "/api/v1/schedule/cancel", &body, 6).await?;
    Ok(())
}

trait LoggedInCfgExt {
    fn logged_in_and_cfg(&self) -> (bool, ShellSettings);
}

impl LoggedInCfgExt for AppStore {
    fn logged_in_and_cfg(&self) -> (bool, ShellSettings) {
        (self.logged_in, self.shell_settings.clone())
    }
}
