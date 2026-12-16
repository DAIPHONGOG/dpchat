//! HTTP Client giao tiếp với dịch vụ NUC LINE Bridge (`http://192.168.5.200:8788`).

use std::path::{Path, PathBuf};
use std::time::Duration;

use base64::Engine as _;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::db::{LineConversation, LineMessage, LineProfile};

pub const DEFAULT_BRIDGE_URL: &str = "http://192.168.5.200:8788";

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct LineBridgeConfig {
    pub bridge_url: String,
    pub bridge_token: String,
}

impl Default for LineBridgeConfig {
    fn default() -> Self {
        Self {
            bridge_url: DEFAULT_BRIDGE_URL.to_string(),
            bridge_token: String::new(),
        }
    }
}

impl LineBridgeConfig {
    pub fn config_path(line_dir: &Path) -> PathBuf {
        line_dir.join("bridge.json")
    }

    pub fn load(line_dir: &Path) -> Self {
        let p = Self::config_path(line_dir);
        std::fs::read_to_string(&p)
            .ok()
            .and_then(|raw| serde_json::from_str::<Self>(&raw).ok())
            .map(|mut c| {
                if c.bridge_url.trim().is_empty() {
                    c.bridge_url = DEFAULT_BRIDGE_URL.to_string();
                }
                c
            })
            .unwrap_or_default()
    }

    pub fn save(&self, line_dir: &Path) -> Result<(), String> {
        std::fs::create_dir_all(line_dir)
            .map_err(|e| format!("Không tạo được thư mục LINE: {e}"))?;
        let raw = serde_json::to_string_pretty(self).map_err(|e| e.to_string())?;
        std::fs::write(Self::config_path(line_dir), raw)
            .map_err(|e| format!("Không lưu được cấu hình cầu nối LINE: {e}"))
    }
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct BridgeHealth {
    pub ok: bool,
    #[serde(default)]
    pub version: String,
    #[serde(default)]
    pub backend: String,
    #[serde(default)]
    pub logged_in: bool,
    #[serde(default)]
    pub profile: Option<LineProfile>,
    #[serde(default)]
    pub message: String,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct LineQrStart {
    pub session_id: String,
    #[serde(default)]
    pub qr_url: String,
    #[serde(default)]
    pub qr_png_b64: String,
    #[serde(default)]
    pub status: String,
    #[serde(default)]
    pub error: String,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct LineQrPoll {
    #[serde(default)]
    pub status: String,
    #[serde(default)]
    pub pin: String,
    #[serde(default)]
    pub profile: Option<LineProfile>,
    #[serde(default)]
    pub error: String,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct LineEventsResponse {
    #[serde(default)]
    pub events: Vec<Value>,
    #[serde(default)]
    pub unread_total: i64,
    #[serde(default)]
    pub server_ts: i64,
}

#[derive(Clone)]
pub struct LineClient {
    http: reqwest::Client,
}

impl LineClient {
    pub fn new() -> Self {
        let http = reqwest::Client::builder()
            .timeout(Duration::from_secs(15))
            .connect_timeout(Duration::from_secs(5))
            .build()
            .unwrap_or_else(|_| reqwest::Client::new());
        Self { http }
    }

    fn endpoint(cfg: &LineBridgeConfig, path: &str) -> String {
        format!(
            "{}/{}",
            cfg.bridge_url.trim().trim_end_matches('/'),
            path.trim_start_matches('/')
        )
    }

    fn apply_auth(req: reqwest::RequestBuilder, cfg: &LineBridgeConfig) -> reqwest::RequestBuilder {
        let tok = cfg.bridge_token.trim();
        if tok.is_empty() {
            req
        } else {
            req.header("X-DPZalo-Bridge-Token", tok)
        }
    }

    pub async fn health(&self, cfg: &LineBridgeConfig) -> Result<BridgeHealth, String> {
        let url = Self::endpoint(cfg, "api/health");
        let resp = Self::apply_auth(self.http.get(&url), cfg)
            .send()
            .await
            .map_err(|e| format!("Không kết nối được NUC LINE Bridge ({url}): {e}"))?;
        if !resp.status().is_success() {
            return Err(format!("NUC LINE Bridge trả mã lỗi HTTP {}", resp.status()));
        }
        resp.json::<BridgeHealth>()
            .await
            .map_err(|e| format!("Phản hồi health không hợp lệ: {e}"))
    }

    pub async fn qr_start(&self, cfg: &LineBridgeConfig) -> Result<LineQrStart, String> {
        let url = Self::endpoint(cfg, "api/qr/start");
        let resp = Self::apply_auth(self.http.post(&url), cfg)
            .send()
            .await
            .map_err(|e| format!("Không tạo được phiên QR LINE: {e}"))?;
        let status = resp.status();
        let body = resp.text().await.unwrap_or_default();
        if !status.is_success() {
            return Err(format!("Lỗi tạo QR LINE (HTTP {status}): {body}"));
        }
        serde_json::from_str::<LineQrStart>(&body)
            .map_err(|e| format!("Dữ liệu QR LINE không hợp lệ: {e}"))
    }

    pub async fn qr_poll(
        &self,
        cfg: &LineBridgeConfig,
        session_id: &str,
    ) -> Result<LineQrPoll, String> {
        let url = Self::endpoint(cfg, &format!("api/qr/poll?session_id={session_id}"));
        let resp = Self::apply_auth(self.http.get(&url), cfg)
            .send()
            .await
            .map_err(|e| format!("Lỗi kiểm tra QR LINE: {e}"))?;
        if !resp.status().is_success() {
            return Err(format!("QR poll HTTP {}", resp.status()));
        }
        resp.json::<LineQrPoll>()
            .await
            .map_err(|e| format!("Phản hồi QR poll lỗi: {e}"))
    }

    pub async fn logout(&self, cfg: &LineBridgeConfig) -> Result<(), String> {
        let url = Self::endpoint(cfg, "api/logout");
        let resp = Self::apply_auth(self.http.post(&url), cfg)
            .send()
            .await
            .map_err(|e| format!("Lỗi đăng xuất LINE: {e}"))?;
        if !resp.status().is_success() {
            return Err(format!("Đăng xuất LINE lỗi HTTP {}", resp.status()));
        }
        Ok(())
    }

    pub async fn fetch_conversations(
        &self,
        cfg: &LineBridgeConfig,
    ) -> Result<Vec<LineConversation>, String> {
        let url = Self::endpoint(cfg, "api/conversations");
        let resp = Self::apply_auth(self.http.get(&url), cfg)
            .send()
            .await
            .map_err(|e| format!("Không tải được danh sách chat LINE: {e}"))?;
        if !resp.status().is_success() {
            return Err(format!("Tải hội thoại LINE lỗi HTTP {}", resp.status()));
        }
        let v: Value = resp.json().await.map_err(|e| e.to_string())?;
        let arr = v
            .get("conversations")
            .cloned()
            .unwrap_or_else(|| Value::Array(Vec::new()));
        serde_json::from_value(arr).map_err(|e| format!("Lỗi đọc danh sách chat LINE: {e}"))
    }

    pub async fn fetch_messages(
        &self,
        cfg: &LineBridgeConfig,
        chat_id: &str,
        limit: usize,
    ) -> Result<Vec<LineMessage>, String> {
        let url = Self::endpoint(cfg, "api/messages");
        let resp = Self::apply_auth(
            self.http
                .get(&url)
                .query(&[("chat_id", chat_id), ("limit", &limit.to_string())]),
            cfg,
        )
        .send()
        .await
        .map_err(|e| format!("Không tải được tin nhắn LINE: {e}"))?;
        if !resp.status().is_success() {
            return Err(format!("Tải tin nhắn LINE lỗi HTTP {}", resp.status()));
        }
        let v: Value = resp.json().await.map_err(|e| e.to_string())?;
        let arr = v
            .get("messages")
            .cloned()
            .unwrap_or_else(|| Value::Array(Vec::new()));
        serde_json::from_value(arr).map_err(|e| format!("Lỗi đọc tin nhắn LINE: {e}"))
    }

    pub async fn send_text(
        &self,
        cfg: &LineBridgeConfig,
        chat_id: &str,
        text: &str,
    ) -> Result<LineMessage, String> {
        let url = Self::endpoint(cfg, "api/messages/send");
        let resp = Self::apply_auth(
            self.http
                .post(&url)
                .json(&json!({ "chat_id": chat_id, "text": text })),
            cfg,
        )
        .send()
        .await
        .map_err(|e| format!("Gửi tin nhắn LINE thất bại: {e}"))?;
        let status = resp.status();
        let body = resp.text().await.unwrap_or_default();
        if !status.is_success() {
            return Err(format!("Gửi tin nhắn LINE lỗi (HTTP {status}): {body}"));
        }
        let v: Value = serde_json::from_str(&body).map_err(|e| e.to_string())?;
        let msg_val = v.get("message").cloned().unwrap_or(Value::Null);
        serde_json::from_value(msg_val).map_err(|e| format!("Phản hồi gửi tin LINE lỗi: {e}"))
    }

    pub async fn send_image_file(
        &self,
        cfg: &LineBridgeConfig,
        chat_id: &str,
        file_path: &Path,
    ) -> Result<LineMessage, String> {
        let bytes = std::fs::read(file_path)
            .map_err(|e| format!("Không đọc được tệp ảnh {}: {e}", file_path.display()))?;
        let name = file_path
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("image.jpg")
            .to_string();
        let b64 = base64::engine::general_purpose::STANDARD.encode(&bytes);
        let url = Self::endpoint(cfg, "api/messages/send-image");
        let resp = Self::apply_auth(
            self.http.post(&url).json(&json!({
                "chat_id": chat_id,
                "filename": name,
                "data_b64": b64,
            })),
            cfg,
        )
        .send()
        .await
        .map_err(|e| format!("Gửi ảnh LINE thất bại: {e}"))?;
        let status = resp.status();
        let body = resp.text().await.unwrap_or_default();
        if !status.is_success() {
            return Err(format!("Gửi ảnh LINE lỗi (HTTP {status}): {body}"));
        }
        let v: Value = serde_json::from_str(&body).map_err(|e| e.to_string())?;
        let msg_val = v.get("message").cloned().unwrap_or(Value::Null);
        serde_json::from_value(msg_val).map_err(|e| format!("Phản hồi gửi ảnh LINE lỗi: {e}"))
    }

    pub async fn poll_events(
        &self,
        cfg: &LineBridgeConfig,
        since_ts: i64,
    ) -> Result<LineEventsResponse, String> {
        let url = Self::endpoint(cfg, &format!("api/events?since_ts={since_ts}"));
        let resp = Self::apply_auth(self.http.get(&url), cfg)
            .send()
            .await
            .map_err(|e| format!("Lỗi poll sự kiện LINE: {e}"))?;
        if !resp.status().is_success() {
            return Err(format!("Events HTTP {}", resp.status()));
        }
        resp.json::<LineEventsResponse>()
            .await
            .map_err(|e| e.to_string())
    }
}

impl Default for LineClient {
    fn default() -> Self {
        Self::new()
    }
}
