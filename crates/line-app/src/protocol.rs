//! Giao thức kết nối trực tiếp tới máy chủ LINE (`https://legy.line-apps.com`) viết thuần Rust:
//! - Không cần NUC Bridge, không qua máy chủ trung gian — hoạt động từ bất cứ đâu giống Zalo!
//! - Hỗ trợ đầy đủ: Đăng nhập QR (`SecondaryQrCodeLoginService`) + mã PIN 6 số, lưu phiên cục bộ,
//!   tải hồ sơ, danh sách hội thoại (`getMessageBoxes`), lịch sử tin nhắn, gửi tin nhắn và đồng bộ realtime.

use std::collections::BTreeMap;
use std::io::Cursor;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use base64::Engine as _;
use qrcodegen::{QrCode, QrCodeEcc};
use serde::{Deserialize, Serialize};

use crate::db::{LineContact, LineConversation, LineDb, LineMessage, LineProfile};
use crate::e2ee::{self, E2eeGroupKey, E2eeKeyPair};
use crate::thrift::{self, TVal, CT_BINARY};

pub const LINE_HOST: &str = "https://legy.line-apps.com";
const LINE_OBS_HOST: &str = "https://obs.line-apps.com";
const LINE_APP_HEADER_DEFAULT: &str = "DESKTOPWIN\t9.7.0.3556\tWINDOWS\t10.0.0-NT-x64";
const LINE_USER_AGENT_DEFAULT: &str = "Line/9.7.0.3556";

fn line_app_header() -> &'static str {
    static VAL: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    VAL.get_or_init(|| {
        std::env::var("DPCHAT_LINE_APP_HEADER")
            .ok()
            .filter(|s| !s.trim().is_empty())
            .or_else(|| {
                std::env::var("DPZALO_LINE_APP_HEADER")
                    .ok()
                    .filter(|s| !s.trim().is_empty())
            })
            .unwrap_or_else(|| LINE_APP_HEADER_DEFAULT.to_string())
    })
}

/// Trả về mã loại thiết bị hiện tại (phần đầu trước `\t` trong `DPCHAT_LINE_APP_HEADER`,
/// ví dụ `DESKTOPWIN`, `ANDROIDSECONDARY`).
pub fn current_device_type() -> &'static str {
    line_app_header()
        .split('\t')
        .next()
        .unwrap_or("DESKTOPWIN")
}

fn line_user_agent() -> &'static str {
    static VAL: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    VAL.get_or_init(|| {
        std::env::var("DPCHAT_LINE_USER_AGENT")
            .ok()
            .filter(|s| !s.trim().is_empty())
            .or_else(|| {
                std::env::var("DPZALO_LINE_USER_AGENT")
                    .ok()
                    .filter(|s| !s.trim().is_empty())
            })
            .unwrap_or_else(|| LINE_USER_AGENT_DEFAULT.to_string())
    })
}

fn line_system_name() -> &'static str {
    static VAL: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    VAL.get_or_init(|| {
        std::env::var("DPCHAT_LINE_SYSTEM_NAME")
            .ok()
            .filter(|s| !s.trim().is_empty())
            .or_else(|| {
                std::env::var("DPZALO_LINE_SYSTEM_NAME")
                    .ok()
                    .filter(|s| !s.trim().is_empty())
            })
            .unwrap_or_else(|| "DPChat Windows".to_string())
    })
}

fn line_model_name() -> &'static str {
    static VAL: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    VAL.get_or_init(|| {
        std::env::var("DPCHAT_LINE_MODEL_NAME")
            .ok()
            .filter(|s| !s.trim().is_empty())
            .or_else(|| {
                std::env::var("DPZALO_LINE_MODEL_NAME")
                    .ok()
                    .filter(|s| !s.trim().is_empty())
            })
            .unwrap_or_else(|| "DPChat-PC".to_string())
    })
}
const PATH_SQR: &str = "/acct/lgn/sq/v1";
const PATH_SQR_LP: &str = "/acct/lp/lgn/sq/v1";
const PATH_TALK: &str = "/S4";
const PATH_SYNC: &str = "/SYNC4";
const PATH_CHANNEL: &str = "/CH4";
const PATH_CALL: &str = "/V4";
const PATH_TOKEN_REFRESH: &str = "/EXT/auth/tokenrefresh/v1";
const MOA_CHANNEL_ID: &str = "1375220249";
const PATH_ALBUM_LIST_ROOM: &str = "/ext/album/api/v6/albums";
const PATH_ALBUM_CREATE: &str = "/ext/album/api/v6/albums/create";

/// Kiểm tra mã lỗi JSON phản hồi từ LINE Album API (LINE thường trả HTTP 200 kể cả khi lỗi).
fn check_album_json_ok(val: &serde_json::Value, context: &str) -> Result<(), String> {
    let code = val.get("code").and_then(|v| v.as_i64()).unwrap_or(0);
    if code != 0 {
        let msg = val
            .get("message")
            .and_then(|v| v.as_str())
            .filter(|s| !s.trim().is_empty())
            .unwrap_or("Không thể thực hiện thao tác Album");
        return Err(format!("{context} (code={code}): {msg}"));
    }
    if let Some(res) = val.get("result").and_then(|r| r.as_object()) {
        if let Some(st) = res.get("status").and_then(|v| v.as_i64()) {
            if st >= 400 {
                let err = res
                    .get("error")
                    .and_then(|v| v.as_str())
                    .unwrap_or("Lỗi máy chủ Album");
                return Err(format!("{context} (HTTP {st}): {err}"));
            }
        }
    }
    Ok(())
}

/// Trích xuất `albumId` từ phản hồi `POST /ext/album/api/v6/albums/create`.
fn extract_created_album_id(val: &serde_json::Value) -> String {
    let res = val.get("result");
    json_id_str(res.and_then(|r| {
        r.get("albumId")
            .or_else(|| r.get("id"))
            .or_else(|| {
                r.get("album")
                    .and_then(|a| a.get("albumId").or_else(|| a.get("id")))
            })
    }))
}

/// Thông tin một Album ảnh trên LINE (từ MoaService `/ext/album/moa/v2/albums`).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct LineAlbum {
    pub album_id: String,
    pub chat_id: String,
    pub title: String,
    pub photo_count: usize,
    pub create_time: i64,
    pub update_time: i64,
}

/// Thông tin một ảnh/video nằm trong Album LINE (`/ext/album/api/v6/albums/{id}/photos`).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct LineAlbumPhoto {
    pub id: String,
    pub oid: String,
    pub is_video: bool,
    pub width: u32,
    pub height: u32,
    pub shot_time: i64,
    pub owner_mid: String,
}

/// Phiên đăng nhập LINE lưu cục bộ tại `<data_dir>/platforms/line/session.json`.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct LineSession {
    pub mid: String,
    pub auth_token: String,
    #[serde(default)]
    pub refresh_token: String,
    #[serde(default)]
    pub certificate: String,
    #[serde(default)]
    pub profile: LineProfile,
    #[serde(default)]
    pub last_revision: i64,
}

impl LineSession {
    pub fn path(line_dir: &Path) -> PathBuf {
        line_dir.join("session.json")
    }

    pub fn load(line_dir: &Path) -> Option<Self> {
        let raw = std::fs::read_to_string(Self::path(line_dir)).ok()?;
        let s: Self = serde_json::from_str(&raw).ok()?;
        if s.auth_token.trim().is_empty() {
            None
        } else {
            Some(s)
        }
    }

    pub fn save(&self, line_dir: &Path) -> Result<(), String> {
        std::fs::create_dir_all(line_dir)
            .map_err(|e| format!("Không tạo được thư mục LINE: {e}"))?;
        let raw = serde_json::to_string_pretty(self).map_err(|e| e.to_string())?;
        std::fs::write(Self::path(line_dir), raw)
            .map_err(|e| format!("Không lưu được phiên LINE: {e}"))
    }

    pub fn remove(line_dir: &Path) {
        let _ = std::fs::remove_file(Self::path(line_dir));
    }
}

/// Dữ liệu phiên QR vừa tạo trực tiếp từ máy chủ LINE.
#[derive(Clone, Debug)]
pub struct DirectQrSession {
    pub auth_session_id: String,
    pub qr_url: String,
    pub qr_png_b64: String,
    pub nonce: String,
    pub max_count: usize,
    pub interval_sec: u64,
    pub qr_priv_key: [u8; 32],
}

/// Kết quả từng bước trong luồng chờ quét QR LINE.
#[derive(Clone, Debug)]
pub enum DirectQrStep {
    PinRequired(String),
    LoggedIn(LineSession),
    Error(String),
}

/// Kết quả một nhịp `SyncService::sync` từ máy chủ LINE:
/// gồm cả tin nhắn mới (`incoming`) lẫn danh sách ID tin nhắn vừa bị thu hồi/xoá (`unsent_ids`).
#[derive(Clone, Debug, Default)]
pub struct LinePollBatch {
    pub incoming: Vec<LineMessage>,
    pub unsent_ids: Vec<String>,
    pub affected_chats: Vec<String>,
}

/// Thông tin một mục `@mention` khi gửi tin nhắn LINE (cá nhân theo `mid` hoặc `@Tất cả`).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct LineMentionTarget {
    pub mid: String,
    pub name: String,
    pub is_all: bool,
}

/// Xây dựng chuỗi JSON chuẩn `contentMetadata["MENTION"]` của LINE
/// (`{"MENTIONEES":[{"S":"0","E":"5","M":"u..."},{"S":"6","E":"14","A":"1"}]}`)
/// với chỉ số `S`/`E` tính theo đơn vị UTF-16 code units như giao thức LINE yêu cầu.
pub fn build_line_mention_metadata(text: &str, mentions: &[LineMentionTarget]) -> Option<String> {
    if text.is_empty() || mentions.is_empty() {
        return None;
    }
    let mut occupied: Vec<(usize, usize)> = Vec::new();
    let mut entries: Vec<(usize, serde_json::Value)> = Vec::new();

    for target in mentions {
        let mut needles: Vec<String> = Vec::new();
        if target.is_all {
            if !target.name.trim().is_empty() {
                needles.push(format!("@{}", target.name.trim()));
            }
            for alias in ["@Tất cả", "@All", "@Mọi người", "@all", "@tất cả"] {
                if !needles.iter().any(|n| n == alias) {
                    needles.push(alias.to_string());
                }
            }
        } else {
            let clean = target.name.trim();
            if clean.is_empty() || target.mid.trim().is_empty() {
                continue;
            }
            needles.push(format!("@{clean}"));
        }

        let mut matched_span: Option<(usize, usize)> = None;
        for needle in &needles {
            let mut search_from = 0usize;
            while let Some(rel) = text[search_from..].find(needle.as_str()) {
                let start = search_from + rel;
                let end = start + needle.len();
                let left_ok = start == 0
                    || text[..start]
                        .chars()
                        .next_back()
                        .map(|c| !c.is_alphanumeric() && c != '_')
                        .unwrap_or(true);
                let right_ok = end == text.len()
                    || text[end..]
                        .chars()
                        .next()
                        .map(|c| !c.is_alphanumeric() && c != '_')
                        .unwrap_or(true);
                let overlaps = occupied.iter().any(|&(os, oe)| start < oe && end > os);
                if left_ok && right_ok && !overlaps {
                    matched_span = Some((start, end));
                    break;
                }
                search_from = start + 1;
                while search_from < text.len() && !text.is_char_boundary(search_from) {
                    search_from += 1;
                }
                if search_from >= text.len() {
                    break;
                }
            }
            if matched_span.is_some() {
                break;
            }
        }

        if let Some((b_start, b_end)) = matched_span {
            occupied.push((b_start, b_end));
            let s_u16 = text[..b_start].encode_utf16().count();
            let e_u16 = s_u16 + text[b_start..b_end].encode_utf16().count();
            let val = if target.is_all {
                serde_json::json!({
                    "S": s_u16.to_string(),
                    "E": e_u16.to_string(),
                    "A": "1"
                })
            } else {
                serde_json::json!({
                    "S": s_u16.to_string(),
                    "E": e_u16.to_string(),
                    "M": target.mid.trim()
                })
            };
            entries.push((b_start, val));
        }
    }

    if entries.is_empty() {
        return None;
    }
    entries.sort_by_key(|(pos, _)| *pos);
    let mentionees: Vec<serde_json::Value> = entries.into_iter().map(|(_, v)| v).collect();
    Some(serde_json::json!({ "MENTIONEES": mentionees }).to_string())
}

#[derive(Clone)]
pub struct LineDirectClient {
    http: reqwest::Client,
}

impl LineDirectClient {
    pub fn new() -> Self {
        let http = reqwest::Client::builder()
            .timeout(Duration::from_secs(45))
            .connect_timeout(Duration::from_secs(10))
            .build()
            .unwrap_or_else(|_| reqwest::Client::new());
        Self { http }
    }

    async fn thrift_call(
        &self,
        path: &str,
        method: &str,
        args: &BTreeMap<i16, TVal>,
        access_token: Option<&str>,
        long_poll_ms: Option<u64>,
    ) -> Result<BTreeMap<i16, TVal>, String> {
        let payload = thrift::encode_call(method, args);
        let url = format!("{LINE_HOST}{path}");
        let mut req = self
            .http
            .post(&url)
            .header("content-type", "application/x-thrift")
            .header("accept", "application/x-thrift")
            .header("user-agent", line_user_agent())
            .header("x-line-application", line_app_header())
            .header("x-lal", "vi_VN")
            .header("x-lpv", "1")
            .header("x-lhm", "POST");
        if let Some(tok) = access_token {
            if !tok.is_empty() {
                req = req.header("x-line-access", tok);
            }
        }
        if let Some(ms) = long_poll_ms {
            req = req
                .header("x-lst", ms.to_string())
                .timeout(Duration::from_millis(ms + 10_000));
        }

        let resp = req
            .body(payload)
            .send()
            .await
            .map_err(|e| format!("Lỗi kết nối máy chủ LINE ({method}): {e}"))?;
        let status = resp.status();
        let bytes = resp
            .bytes()
            .await
            .map_err(|e| format!("Lỗi đọc phản hồi LINE ({method}): {e}"))?;
        if !status.is_success() {
            return Err(format!("LINE trả HTTP {status} khi gọi {method}"));
        }
        if bytes.is_empty() {
            if long_poll_ms.is_some() {
                return Err(format!(
                    "LINE long-poll phản hồi rỗng ({method}, HTTP {status})"
                ));
            }
            return Ok(BTreeMap::new());
        }
        let (_m, msg_type, body) = thrift::decode_reply(&bytes)?;
        // msg_type == 3 là TApplicationException
        if msg_type == 3 {
            let reason = body
                .get(&1)
                .and_then(TVal::as_str)
                .unwrap_or("Lỗi ứng dụng Thrift");
            return Err(format!("LINE {method}: {reason}"));
        }
        // Kiểm tra exception ở field 1 (thường là TalkException / SecondaryQrCodeLoginException)
        if !body.contains_key(&0) {
            if let Some(exc) = body.get(&1) {
                let code = exc.field(1).and_then(TVal::as_i64).unwrap_or(-1);
                let reason = exc
                    .field(2)
                    .and_then(TVal::as_str)
                    .unwrap_or("Yêu cầu bị từ chối");
                return Err(format!("LINE {method} lỗi (code={code}): {reason}"));
            }
        }
        Ok(body)
    }

    /// Bước 1+2: Tạo phiên QR trực tiếp với máy chủ LINE và tự vẽ ảnh PNG QR trong Rust.
    pub async fn start_qr_session(&self) -> Result<DirectQrSession, String> {
        let r_sess = self
            .thrift_call(PATH_SQR, "createSession", &BTreeMap::new(), None, None)
            .await?;
        let auth_session_id = r_sess
            .get(&0)
            .and_then(|v| v.field(1))
            .and_then(TVal::as_str)
            .ok_or_else(|| "LINE không trả authSessionId khi tạo phiên QR".to_string())?
            .to_string();

        let mut args = BTreeMap::new();
        args.insert(
            1,
            TVal::struct_from([(1, TVal::Str(auth_session_id.clone()))]),
        );

        // Ưu tiên createQrCodeForSecure (chuẩn LINE mới), fallback createQrCode nếu cần.
        let (callback_url, max_count, interval_sec, nonce) = match self
            .thrift_call(PATH_SQR, "createQrCodeForSecure", &args, None, None)
            .await
        {
            Ok(r) => {
                let ok_val = r.get(&0).ok_or("Phản hồi createQrCodeForSecure trống")?;
                let url = ok_val
                    .field(1)
                    .and_then(TVal::as_str)
                    .ok_or("Thiếu callbackUrl trong phản hồi QR LINE")?
                    .to_string();
                let mc = ok_val
                    .field(2)
                    .and_then(TVal::as_i64)
                    .unwrap_or(12)
                    .clamp(1, 20) as usize;
                let iv = ok_val
                    .field(3)
                    .and_then(TVal::as_i64)
                    .unwrap_or(30)
                    .clamp(10, 180) as u64;
                let nonce = ok_val
                    .field(4)
                    .and_then(TVal::as_str)
                    .unwrap_or("")
                    .to_string();
                (url, mc, iv, nonce)
            }
            Err(_) => {
                let r = self
                    .thrift_call(PATH_SQR, "createQrCode", &args, None, None)
                    .await?;
                let url = r
                    .get(&0)
                    .and_then(|v| v.field(1))
                    .and_then(TVal::as_str)
                    .ok_or("Thiếu callbackUrl khi gọi createQrCode")?
                    .to_string();
                (url, 6, 30, String::new())
            }
        };

        // Sinh cặp khoá X25519 thật (giữ priv_key để giải mã e2eeInfo khi hoàn tất đăng nhập QR).
        let (qr_priv_key, pub_key) = e2ee::generate_x25519_keypair();
        let secret_b64 = base64::engine::general_purpose::STANDARD.encode(pub_key);
        let secret_enc = url_encode_component(&secret_b64);
        let sep = if callback_url.contains('?') { '&' } else { '?' };
        let full_qr_url = format!("{callback_url}{sep}secret={secret_enc}&e2eeVersion=1");
        let qr_png_b64 = render_qr_png_b64(&full_qr_url)?;

        Ok(DirectQrSession {
            auth_session_id,
            qr_url: full_qr_url,
            qr_png_b64,
            nonce,
            max_count,
            interval_sec,
            qr_priv_key,
        })
    }

    /// Chờ người dùng quét QR trên điện thoại (long-poll tới `/acct/lp/lgn/sq/v1`).
    pub async fn wait_qr_scanned(&self, qr: &DirectQrSession) -> Result<(), String> {
        let mut args = BTreeMap::new();
        args.insert(
            1,
            TVal::struct_from([(1, TVal::Str(qr.auth_session_id.clone()))]),
        );
        let wait_ms = qr.interval_sec.clamp(10, 180) * 1000;
        let attempts = qr.max_count.clamp(1, 20);
        for _ in 0..attempts {
            match self
                .thrift_call(
                    PATH_SQR_LP,
                    "checkQrCodeVerified",
                    &args,
                    Some(&qr.auth_session_id),
                    Some(wait_ms),
                )
                .await
            {
                Ok(_) => return Ok(()),
                Err(e) if is_retryable_long_poll_err(&e) => continue,
                Err(e) => return Err(e),
            }
        }
        Err("Hết thời gian chờ quét mã QR LINE. Vui lòng tạo mã QR mới.".into())
    }

    /// Xác thực bằng certificate cũ.
    /// QUAN TRỌNG: Máy trạng thái LINE BẮT BUỘC phải gọi `verifyCertificate` ngay sau
    /// `checkQrCodeVerified` (kể cả khi chưa có certificate cũ, chỉ gửi field 1 = authSessionId)
    /// trước khi được phép gọi `createPinCode`, nếu bỏ qua máy chủ sẽ báo lỗi `code=100` hết hạn.
    pub async fn verify_certificate(
        &self,
        auth_session_id: &str,
        certificate: &str,
    ) -> bool {
        let args = build_verify_certificate_args(auth_session_id, certificate);
        self.thrift_call(PATH_SQR, "verifyCertificate", &args, None, None)
            .await
            .is_ok()
    }

    /// Yêu cầu LINE sinh mã PIN 6 số để hiển thị trên màn hình DPChat.
    pub async fn create_pin_code(&self, auth_session_id: &str) -> Result<String, String> {
        let mut args = BTreeMap::new();
        args.insert(
            1,
            TVal::struct_from([(1, TVal::Str(auth_session_id.to_string()))]),
        );
        let r = self
            .thrift_call(PATH_SQR, "createPinCode", &args, None, None)
            .await?;
        r.get(&0)
            .and_then(|v| v.field(1))
            .and_then(TVal::as_str)
            .map(str::to_string)
            .ok_or_else(|| "LINE không trả về mã PIN 6 số".to_string())
    }

    /// Chờ người dùng nhập xong mã PIN 6 số trên app LINE điện thoại.
    pub async fn wait_pin_verified(&self, qr: &DirectQrSession) -> Result<(), String> {
        let mut args = BTreeMap::new();
        args.insert(
            1,
            TVal::struct_from([(1, TVal::Str(qr.auth_session_id.clone()))]),
        );
        let wait_ms = qr.interval_sec.clamp(10, 180) * 1000;
        let attempts = qr.max_count.clamp(1, 20);
        for _ in 0..attempts {
            match self
                .thrift_call(
                    PATH_SQR_LP,
                    "checkPinCodeVerified",
                    &args,
                    Some(&qr.auth_session_id),
                    Some(wait_ms),
                )
                .await
            {
                Ok(_) => return Ok(()),
                Err(e) if is_retryable_long_poll_err(&e) => continue,
                Err(e) => return Err(e),
            }
        }
        Err("Hết thời gian chờ xác nhận mã PIN 6 số trên điện thoại".into())
    }

    /// Hoàn tất đăng nhập QR và nhận `authToken`, `certificate` cùng bộ khoá E2EE từ điện thoại.
    pub async fn finish_qr_login(
        &self,
        qr: &DirectQrSession,
    ) -> Result<(LineSession, Vec<E2eeKeyPair>), String> {
        let mut req_fields = vec![
            (1, TVal::Str(qr.auth_session_id.clone())),
            (2, TVal::Str(line_system_name().to_string())),
            (3, TVal::Str(line_model_name().to_string())),
            (4, TVal::Bool(true)),
        ];
        if !qr.nonce.is_empty() {
            req_fields.push((5, TVal::Str(qr.nonce.clone())));
        }
        let mut args = BTreeMap::new();
        args.insert(1, TVal::struct_from(req_fields));

        let method = if !qr.nonce.is_empty() {
            "qrCodeLoginV2ForSecure"
        } else {
            "qrCodeLoginV2"
        };
        let r = match self.thrift_call(PATH_SQR, method, &args, None, None).await {
            Ok(v) => v,
            Err(first_err) if method == "qrCodeLoginV2ForSecure" => {
                // Fallback về qrCodeLoginV2 tiêu chuẩn (bỏ field 5 nonce), giữ chi tiết lỗi gốc nếu cũng thất bại
                let mut fb_args = BTreeMap::new();
                fb_args.insert(
                    1,
                    TVal::struct_from([
                        (1, TVal::Str(qr.auth_session_id.clone())),
                        (2, TVal::Str(line_system_name().to_string())),
                        (3, TVal::Str(line_model_name().to_string())),
                        (4, TVal::Bool(true)),
                    ]),
                );
                self.thrift_call(PATH_SQR, "qrCodeLoginV2", &fb_args, None, None)
                    .await
                    .map_err(|fb_err| format!("{first_err} | fallback: {fb_err}"))?
            }
            Err(e) => return Err(e),
        };

        let ok_val = r.get(&0).ok_or("LINE không trả kết quả đăng nhập QR")?;
        let certificate = ok_val
            .field(1)
            .and_then(TVal::as_str)
            .unwrap_or("")
            .to_string();
        let token_v3 = ok_val.field(3);
        let auth_token = token_v3
            .and_then(|t| t.field(1))
            .and_then(TVal::as_str)
            .or_else(|| ok_val.field(2).and_then(TVal::as_str))
            .unwrap_or("")
            .to_string();
        let refresh_token = token_v3
            .and_then(|t| t.field(2))
            .and_then(TVal::as_str)
            .unwrap_or("")
            .to_string();
        let mid = ok_val
            .field(4)
            .and_then(TVal::as_str)
            .unwrap_or("")
            .to_string();

        if auth_token.is_empty() {
            return Err("Không lấy được accessToken từ phản hồi qrCodeLoginV2".into());
        }

        // Giải mã bộ khoá E2EE (Keychain) mà điện thoại gửi kèm trong phản hồi đăng nhập QR.
        let e2ee_keys = extract_e2ee_keys_from_login_reply(ok_val, &qr.qr_priv_key);

        let mut sess = LineSession {
            mid: mid.clone(),
            auth_token,
            refresh_token,
            certificate,
            profile: LineProfile {
                mid,
                name: "LINE".into(),
                avatar: String::new(),
            },
            last_revision: 0,
        };
        if let Ok(prof) = self.get_profile(&sess.auth_token).await {
            if !prof.mid.is_empty() {
                sess.mid = prof.mid.clone();
            }
            sess.profile = prof;
        }
        Ok((sess, e2ee_keys))
    }

    /// Lấy hồ sơ tài khoản LINE đang đăng nhập (`TalkService::getProfile`).
    pub async fn get_profile(&self, auth_token: &str) -> Result<LineProfile, String> {
        let mut args = BTreeMap::new();
        args.insert(1, TVal::I32(0));
        let r = self
            .thrift_call(PATH_TALK, "getProfile", &args, Some(auth_token), None)
            .await?;
        let p = r.get(&0).ok_or("Phản hồi getProfile trống")?;
        let mid = p.field(1).and_then(TVal::as_str).unwrap_or("").to_string();
        let name = p
            .field(20)
            .and_then(TVal::as_str)
            .unwrap_or("LINE User")
            .to_string();
        let pic = p.field(22).and_then(TVal::as_str).unwrap_or("");
        Ok(LineProfile {
            mid,
            name,
            avatar: format_line_avatar(pic),
        })
    }

    /// Lấy mốc revision sự kiện mới nhất trên máy chủ (`TalkService::getLastOpRevision`).
    pub async fn get_last_op_revision(&self, auth_token: &str) -> Result<i64, String> {
        let r = self
            .thrift_call(
                PATH_TALK,
                "getLastOpRevision",
                &BTreeMap::new(),
                Some(auth_token),
                None,
            )
            .await?;
        r.get(&0)
            .and_then(TVal::as_i64)
            .ok_or_else(|| "LINE không trả về lastOpRevision".to_string())
    }

    /// Tự động làm mới `authToken` bằng `refreshToken` (`/EXT/auth/tokenrefresh/v1`).
    pub async fn refresh_access_token(
        &self,
        auth_token: &str,
        refresh_token: &str,
    ) -> Result<(String, String), String> {
        if refresh_token.trim().is_empty() {
            return Err("Không có refresh_token để làm mới phiên LINE".into());
        }
        let mut args = BTreeMap::new();
        args.insert(
            1,
            TVal::struct_from([(1, TVal::Str(refresh_token.to_string()))]),
        );
        let r = self
            .thrift_call(
                PATH_TOKEN_REFRESH,
                "refresh",
                &args,
                Some(auth_token),
                None,
            )
            .await?;
        let ok = r.get(&0).ok_or("Phản hồi refresh token LINE trống")?;
        let new_access = ok
            .field(1)
            .and_then(TVal::as_str)
            .unwrap_or("")
            .to_string();
        let new_refresh = ok
            .field(2)
            .and_then(TVal::as_str)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .unwrap_or_else(|| refresh_token.to_string());
        if new_access.is_empty() {
            return Err("Máy chủ LINE không cấp accessToken mới".into());
        }
        Ok((new_access, new_refresh))
    }

    /// Tải danh sách hộp tin nhắn (1-1 & nhóm) trực tiếp từ `TalkService::getMessageBoxes`.
    /// Đúng chuẩn Thrift: field 2 = `MessageBoxListRequest { 3: activeOnly, 4: limit, 5: withUnreadCount, 6: lastMessagesCount }`,
    /// field 3 = `syncReason` (0).
    pub async fn fetch_conversations(
        &self,
        auth_token: &str,
        my_mid: &str,
        db: &LineDb,
    ) -> Result<Vec<LineConversation>, String> {
        let args = build_get_message_boxes_args(100, 1);
        let r = self
            .thrift_call(PATH_TALK, "getMessageBoxes", &args, Some(auth_token), None)
            .await?;
        let boxes = r
            .get(&0)
            .and_then(|v| v.field(1))
            .and_then(TVal::as_list)
            .unwrap_or(&[]);

        let mut user_mids = Vec::new();
        let mut group_mids = Vec::new();
        let mut parsed = Vec::new();

        for b in boxes {
            let id = b.field(1).and_then(TVal::as_str).unwrap_or("").to_string();
            if id.is_empty() {
                continue;
            }
            let mid_type = b.field(2).and_then(TVal::as_i64).unwrap_or(0);
            let is_group = mid_type == 2 || id.starts_with('c') || id.starts_with('r');
            if is_group {
                group_mids.push(id.clone());
            } else {
                user_mids.push(id.clone());
            }
            // Trong TMessageBox thực tế:
            // field 4 = lastDeliveredMessageId { 1: deliveredTime(ms), 2: messageId }
            // field 6 = unreadCount
            // field 7 = lastMessages (List<Message>)
            let last_ts_box = b
                .field(4)
                .and_then(|v| v.field(1))
                .and_then(TVal::as_i64)
                .unwrap_or(0);
            let unread = b
                .field(6)
                .and_then(TVal::as_i64)
                .unwrap_or(0)
                .clamp(0, 99_999);
            let last_msg = match b.field(7).and_then(TVal::as_list).and_then(|l| l.first()) {
                Some(m) => {
                    let mut raw = parse_raw_talk_message(m, my_mid, &id);
                    self.decrypt_raw_message_if_needed(auth_token, my_mid, db, &mut raw)
                        .await;
                    Some(raw.msg)
                }
                None => None,
            };
            let (last_text, last_ts) = match last_msg {
                Some(m) => (m.text, m.ts.max(last_ts_box)),
                None => (String::new(), last_ts_box),
            };
            parsed.push(LineConversation {
                id: id.clone(),
                name: id,
                avatar: String::new(),
                is_group,
                last_text,
                last_ts,
                unread,
                pinned: false,
                muted: false,
                hidden: false,
                announced_msg_id: String::new(),
                announced_text: String::new(),
                member_count: 0,
            });
        }

        // Bổ sung các nhóm thành viên (nếu có nhóm chưa nằm trong getMessageBoxes)
        let mut gm_args = BTreeMap::new();
        gm_args.insert(
            1,
            TVal::struct_from([(1, TVal::Bool(true)), (2, TVal::Bool(false))]),
        );
        gm_args.insert(2, TVal::I32(0));
        if let Ok(gm_res) = self
            .thrift_call(PATH_TALK, "getAllChatMids", &gm_args, Some(auth_token), None)
            .await
        {
            if let Some(member_mids) = gm_res
                .get(&0)
                .and_then(|v| v.field(1))
                .and_then(TVal::as_list)
            {
                for g in member_mids {
                    if let Some(gid) = g.as_str() {
                        if !gid.is_empty() && !parsed.iter().any(|x| x.id == gid) {
                            group_mids.push(gid.to_string());
                            parsed.push(LineConversation {
                                id: gid.to_string(),
                                name: gid.to_string(),
                                avatar: String::new(),
                                is_group: true,
                                last_text: String::new(),
                                last_ts: 0,
                                unread: 0,
                                pinned: false,
                                muted: false,
                                hidden: false,
                                announced_msg_id: String::new(),
                                announced_text: String::new(),
                                member_count: 0,
                            });
                        }
                    }
                }
            }
        }

        // Bổ sung tên hiển thị cho liên hệ 1-1 (`getContacts`) và lưu cache `line_contacts`
        if !user_mids.is_empty() {
            let mut c_args = BTreeMap::new();
            c_args.insert(
                2,
                TVal::List(
                    CT_BINARY,
                    user_mids.iter().cloned().map(TVal::Str).collect(),
                ),
            );
            if let Ok(cr) = self
                .thrift_call(PATH_TALK, "getContacts", &c_args, Some(auth_token), None)
                .await
            {
                if let Some(list) = cr.get(&0).and_then(TVal::as_list) {
                    let mut cached_contacts = Vec::new();
                    for c in list {
                        let mid = c.field(1).and_then(TVal::as_str).unwrap_or("");
                        let overridden = c.field(34).and_then(TVal::as_str).unwrap_or("");
                        let display = c.field(22).and_then(TVal::as_str).unwrap_or("");
                        let name = if !overridden.trim().is_empty() {
                            overridden
                        } else {
                            display
                        };
                        let pic = c
                            .field(24)
                            .and_then(TVal::as_str)
                            .filter(|s| !s.is_empty())
                            .or_else(|| c.field(26).and_then(TVal::as_str))
                            .unwrap_or("");
                        let avatar = format_line_avatar(pic);
                        if !mid.is_empty() && (!name.is_empty() || !avatar.is_empty()) {
                            cached_contacts.push((
                                mid.to_string(),
                                name.to_string(),
                                avatar.clone(),
                            ));
                        }
                        if let Some(item) = parsed.iter_mut().find(|x| x.id == mid) {
                            if !name.is_empty() {
                                item.name = name.to_string();
                            }
                            item.avatar = avatar;
                        }
                    }
                    db.upsert_contacts(&cached_contacts);
                }
            }
        }

        // Bổ sung tên hiển thị & sĩ số thành viên cho nhóm (`getChats(withMembers=true)`)
        if !group_mids.is_empty() {
            let mut g_args = BTreeMap::new();
            g_args.insert(
                1,
                TVal::struct_from([
                    (
                        1,
                        TVal::List(
                            CT_BINARY,
                            group_mids.iter().cloned().map(TVal::Str).collect(),
                        ),
                    ),
                    (2, TVal::Bool(true)),
                    (3, TVal::Bool(false)),
                ]),
            );
            if let Ok(gr) = self
                .thrift_call(PATH_TALK, "getChats", &g_args, Some(auth_token), None)
                .await
            {
                if let Some(list) = gr
                    .get(&0)
                    .and_then(|v| v.field(1))
                    .and_then(TVal::as_list)
                {
                    for g in list {
                        let mid = g.field(2).and_then(TVal::as_str).unwrap_or("");
                        let name = g.field(6).and_then(TVal::as_str).unwrap_or("");
                        let pic = g.field(7).and_then(TVal::as_str).unwrap_or("");
                        let m_cnt = g
                            .field(8)
                            .and_then(|e| e.field(1))
                            .and_then(|ge| ge.field(4))
                            .and_then(|v| match v {
                                TVal::Map(_, _, entries) => Some(entries.len() as i64),
                                _ => None,
                            })
                            .unwrap_or(0);
                        if let Some(item) = parsed.iter_mut().find(|x| x.id == mid) {
                            if !name.is_empty() {
                                item.name = name.to_string();
                            }
                            item.avatar = format_line_avatar(pic);
                            if m_cnt > 0 {
                                item.member_count = m_cnt;
                            }
                        }
                    }
                }
            }
        }

        parsed.sort_by(|a, b| b.last_ts.cmp(&a.last_ts));
        Ok(parsed)
    }

    /// Tải lịch sử tin nhắn gần nhất của 1 hội thoại (`getRecentMessagesV2`) và tự động giải mã E2EE.
    pub async fn fetch_messages(
        &self,
        auth_token: &str,
        my_mid: &str,
        chat_id: &str,
        limit: usize,
        db: &LineDb,
    ) -> Result<Vec<LineMessage>, String> {
        let args = build_get_recent_messages_args(chat_id, limit);
        let r = self
            .thrift_call(
                PATH_TALK,
                "getRecentMessagesV2",
                &args,
                Some(auth_token),
                None,
            )
            .await?;
        let list = r.get(&0).and_then(TVal::as_list).unwrap_or(&[]);
        let mut out = Vec::with_capacity(list.len());
        for m in list {
            let mut raw = parse_raw_talk_message(m, my_mid, chat_id);
            self.decrypt_raw_message_if_needed(auth_token, my_mid, db, &mut raw)
                .await;
            out.push(raw.msg);
        }
        self.populate_sender_names(auth_token, my_mid, db, &mut out)
            .await;
        out.sort_by_key(|m| m.ts);
        Ok(out)
    }

    /// Gửi tin nhắn chữ trực tiếp qua `TalkService::sendMessage` (tự động mã hoá E2EE v2 khi có khoá,
    /// hỗ trợ trả lời tin nhắn qua `reply_to_id` và đính kèm `@mention` / `@Tất cả`).
    #[allow(clippy::too_many_arguments)]
    pub async fn send_text(
        &self,
        auth_token: &str,
        my_mid: &str,
        chat_id: &str,
        text: &str,
        reply_to_id: Option<&str>,
        mentions: &[LineMentionTarget],
        db: &LineDb,
    ) -> Result<LineMessage, String> {
        let is_group = chat_id.starts_with('c') || chat_id.starts_with('r');
        let reply_clean = reply_to_id.map(str::trim).filter(|s| !s.is_empty());
        let mention_meta = build_line_mention_metadata(text, mentions);
        // Ưu tiên gửi mã hoá E2EE v2 nếu đã có khoá E2EE cá nhân trong line.db
        if db.has_self_e2ee_keys() {
            if let Ok(chunks) = self
                .encrypt_text_for_chat(
                    auth_token,
                    my_mid,
                    chat_id,
                    text,
                    mention_meta.as_deref(),
                    is_group,
                    db,
                )
                .await
            {
                let mut msg_fields: Vec<(i16, TVal)> = vec![
                    (2, TVal::Str(chat_id.to_string())),
                    (3, TVal::I32(if is_group { 2 } else { 0 })),
                    (15, TVal::I32(0)),
                    (
                        18,
                        TVal::Map(
                            CT_BINARY,
                            CT_BINARY,
                            vec![(TVal::Str("e2eeVersion".into()), TVal::Str("2".into()))],
                        ),
                    ),
                    (
                        20,
                        TVal::List(CT_BINARY, chunks.into_iter().map(TVal::Bytes).collect()),
                    ),
                ];
                if let Some(rid) = reply_clean {
                    msg_fields.push((21, TVal::Str(rid.to_string())));
                    msg_fields.push((22, TVal::I32(3))); // REPLY
                    msg_fields.push((24, TVal::I32(1))); // TALK
                }
                let mut args = BTreeMap::new();
                args.insert(1, TVal::I32((now_ms() & 0x7fff_ffff) as i32));
                args.insert(2, TVal::struct_from(msg_fields));
                if let Ok(r) = self
                    .thrift_call(PATH_TALK, "sendMessage", &args, Some(auth_token), None)
                    .await
                {
                    if let Some(m) = r.get(&0) {
                        let mut parsed = parse_talk_message(m, my_mid, chat_id);
                        parsed.mine = true;
                        parsed.text = text.to_string();
                        if let Some(rid) = reply_clean {
                            if parsed.reply_to_id.is_empty() {
                                parsed.reply_to_id = rid.to_string();
                            }
                        }
                        return Ok(parsed);
                    }
                    return Ok(LineMessage {
                        id: format!("local_{}", now_ms()),
                        chat_id: chat_id.to_string(),
                        sender_id: my_mid.to_string(),
                        sender_name: String::new(),
                        mine: true,
                        msg_type: "text".into(),
                        text: text.to_string(),
                        media_url: String::new(),
                        ts: now_ms(),
                        reply_to_id: reply_clean.unwrap_or("").to_string(),
                        reactions: String::new(),
                        unsent: false,
                        ..Default::default()
                    });
                }
            }
        }

        // Gửi tin nhắn chữ thường (cho phòng chưa bật E2EE hoặc fallback)
        let mut msg_fields: Vec<(i16, TVal)> = vec![
            (2, TVal::Str(chat_id.to_string())),
            (3, TVal::I32(if is_group { 2 } else { 0 })),
            (10, TVal::Str(text.to_string())),
            (15, TVal::I32(0)),
        ];
        if let Some(meta) = mention_meta.as_ref() {
            msg_fields.push((
                18,
                TVal::Map(
                    CT_BINARY,
                    CT_BINARY,
                    vec![(TVal::Str("MENTION".into()), TVal::Str(meta.clone()))],
                ),
            ));
        }
        if let Some(rid) = reply_clean {
            msg_fields.push((21, TVal::Str(rid.to_string())));
            msg_fields.push((22, TVal::I32(3)));
            msg_fields.push((24, TVal::I32(1)));
        }
        let mut args = BTreeMap::new();
        args.insert(1, TVal::I32((now_ms() & 0x7fff_ffff) as i32));
        args.insert(2, TVal::struct_from(msg_fields));
        let r = match self
            .thrift_call(PATH_TALK, "sendMessage", &args, Some(auth_token), None)
            .await
        {
            Ok(v) => v,
            Err(err) if err.to_ascii_uppercase().contains("E2EE") && !db.has_self_e2ee_keys() => {
                return Err(
                    "Phòng chat này bật mã hoá đầu cuối E2EE — hãy bấm 'Đồng bộ khoá E2EE' (quét lại QR 1 lần) để gửi và đọc tin."
                        .into(),
                );
            }
            Err(e) => return Err(e),
        };
        if let Some(m) = r.get(&0) {
            let mut parsed = parse_talk_message(m, my_mid, chat_id);
            parsed.mine = true;
            if parsed.text.is_empty() {
                parsed.text = text.to_string();
            }
            if let Some(rid) = reply_clean {
                if parsed.reply_to_id.is_empty() {
                    parsed.reply_to_id = rid.to_string();
                }
            }
            return Ok(parsed);
        }
        Ok(LineMessage {
            id: format!("local_{}", now_ms()),
            chat_id: chat_id.to_string(),
            sender_id: my_mid.to_string(),
            sender_name: String::new(),
            mine: true,
            msg_type: "text".into(),
            text: text.to_string(),
            media_url: String::new(),
            ts: now_ms(),
            reply_to_id: reply_clean.unwrap_or("").to_string(),
            reactions: String::new(),
            unsent: false,
            ..Default::default()
        })
    }

    /// Gửi Sticker LINE (`TalkService::sendMessage`, `contentType = 7`).
    pub async fn send_sticker(
        &self,
        auth_token: &str,
        my_mid: &str,
        chat_id: &str,
        pkg_id: &str,
        stk_id: &str,
        stk_ver: &str,
    ) -> Result<LineMessage, String> {
        let sid = stk_id.trim();
        let pid = pkg_id.trim();
        if sid.is_empty() || pid.is_empty() {
            return Err("Mã Sticker LINE không hợp lệ".into());
        }
        let ver = if stk_ver.trim().is_empty() {
            "1"
        } else {
            stk_ver.trim()
        };
        let is_group = chat_id.starts_with('c') || chat_id.starts_with('r');
        let msg_fields: Vec<(i16, TVal)> = vec![
            (2, TVal::Str(chat_id.to_string())),
            (3, TVal::I32(if is_group { 2 } else { 0 })),
            (15, TVal::I32(7)), // STICKER
            (
                18,
                TVal::Map(
                    CT_BINARY,
                    CT_BINARY,
                    vec![
                        (TVal::Str("STKPKGID".into()), TVal::Str(pid.to_string())),
                        (TVal::Str("STKID".into()), TVal::Str(sid.to_string())),
                        (TVal::Str("STKVER".into()), TVal::Str(ver.to_string())),
                        (TVal::Str("STKTXT".into()), TVal::Str("[Sticker]".into())),
                    ],
                ),
            ),
        ];
        let mut args = BTreeMap::new();
        args.insert(1, TVal::I32((now_ms() & 0x7fff_ffff) as i32));
        args.insert(2, TVal::struct_from(msg_fields));
        let r = self
            .thrift_call(PATH_TALK, "sendMessage", &args, Some(auth_token), None)
            .await?;
        if let Some(m) = r.get(&0) {
            let mut parsed = parse_talk_message(m, my_mid, chat_id);
            parsed.mine = true;
            parsed.msg_type = "sticker".into();
            if parsed.media_url.is_empty() {
                parsed.media_url = format!("line-stk://{sid}");
            }
            if parsed.text.is_empty() {
                parsed.text = "[Nhãn dán]".into();
            }
            return Ok(parsed);
        }
        Ok(LineMessage {
            id: format!("local_stk_{}", now_ms()),
            chat_id: chat_id.to_string(),
            sender_id: my_mid.to_string(),
            sender_name: String::new(),
            mine: true,
            msg_type: "sticker".into(),
            text: "[Nhãn dán]".into(),
            media_url: format!("line-stk://{sid}"),
            ts: now_ms(),
            ..Default::default()
        })
    }

    /// Thả cảm xúc vào một tin nhắn LINE (`TalkService::react`).
    /// `reaction_code`: 2=👍(NICE), 3=❤️(LOVE), 4=😂(FUN), 5=😮(AMAZE), 6=😢(SAD), 7=😡(OMG).
    pub async fn react_message(
        &self,
        auth_token: &str,
        msg_id: &str,
        reaction_code: i32,
    ) -> Result<(), String> {
        let mid_num = msg_id
            .trim()
            .parse::<i64>()
            .map_err(|_| "ID tin nhắn LINE không hợp lệ để thả cảm xúc".to_string())?;
        let mut args = BTreeMap::new();
        args.insert(
            1,
            TVal::struct_from([
                (1, TVal::I32((now_ms() & 0x7fff_ffff) as i32)),
                (2, TVal::I64(mid_num)),
                (3, TVal::struct_from([(1, TVal::I32(reaction_code))])),
            ]),
        );
        self.thrift_call(PATH_TALK, "react", &args, Some(auth_token), None)
            .await?;
        Ok(())
    }

    /// Thu hồi một tin nhắn đã gửi (`TalkService::unsendMessage`).
    pub async fn unsend_message(&self, auth_token: &str, msg_id: &str) -> Result<(), String> {
        let mut args = BTreeMap::new();
        args.insert(1, TVal::I32((now_ms() & 0x7fff_ffff) as i32));
        args.insert(2, TVal::Str(msg_id.to_string()));
        self.thrift_call(PATH_TALK, "unsendMessage", &args, Some(auth_token), None)
            .await?;
        Ok(())
    }

    /// Đánh dấu đã đọc hội thoại trên máy chủ LINE (`TalkService::sendChatChecked`).
    pub async fn send_chat_checked(
        &self,
        auth_token: &str,
        chat_id: &str,
        last_msg_id: &str,
    ) -> Result<(), String> {
        if chat_id.trim().is_empty() || last_msg_id.trim().is_empty() {
            return Ok(());
        }
        let mut args = BTreeMap::new();
        args.insert(1, TVal::I32((now_ms() & 0x7fff_ffff) as i32));
        args.insert(2, TVal::Str(chat_id.to_string()));
        args.insert(3, TVal::Str(last_msg_id.to_string()));
        args.insert(4, TVal::I8(0));
        let _ = self
            .thrift_call(PATH_TALK, "sendChatChecked", &args, Some(auth_token), Some(8_000))
            .await;
        Ok(())
    }

    /// Tải thêm tin nhắn cũ hơn mốc `(end_ts, end_msg_id)` (`TalkService::getPreviousMessagesV2WithRequest`).
    #[allow(clippy::too_many_arguments)]
    pub async fn fetch_previous_messages(
        &self,
        auth_token: &str,
        my_mid: &str,
        chat_id: &str,
        end_ts: i64,
        end_msg_id: &str,
        limit: i32,
        db: &LineDb,
    ) -> Result<Vec<LineMessage>, String> {
        let end_id_num = end_msg_id
            .trim()
            .parse::<i64>()
            .map_err(|_| "Không có ID tin nhắn cũ hợp lệ để tải thêm".to_string())?;
        let mut args = BTreeMap::new();
        args.insert(
            2,
            TVal::struct_from([
                (1, TVal::Str(chat_id.to_string())),
                (
                    2,
                    TVal::struct_from([(1, TVal::I64(end_ts)), (2, TVal::I64(end_id_num))]),
                ),
                (3, TVal::I32(limit.clamp(10, 100))),
                (4, TVal::Bool(true)),
                (5, TVal::Bool(false)),
            ]),
        );
        args.insert(3, TVal::I32(0));
        let r = self
            .thrift_call(
                PATH_TALK,
                "getPreviousMessagesV2WithRequest",
                &args,
                Some(auth_token),
                None,
            )
            .await?;
        let Some(list) = r.get(&0).and_then(TVal::as_list) else {
            return Ok(Vec::new());
        };
        let mut out = Vec::with_capacity(list.len());
        for m in list {
            let mut raw = parse_raw_talk_message(m, my_mid, chat_id);
            self.decrypt_raw_message_if_needed(auth_token, my_mid, db, &mut raw)
                .await;
            out.push(raw.msg);
        }
        self.populate_sender_names(auth_token, my_mid, db, &mut out)
            .await;
        out.sort_by_key(|m| m.ts);
        Ok(out)
    }

    // ==================== KHOÁ & GIẢI MÃ E2EE LETTER SEALING ====================

    async fn get_e2ee_public_key(
        &self,
        auth_token: &str,
        mid: &str,
        key_id: i32,
    ) -> Result<[u8; 32], String> {
        let mut args = BTreeMap::new();
        args.insert(2, TVal::Str(mid.to_string()));
        args.insert(3, TVal::I32(1));
        args.insert(4, TVal::I32(key_id));
        let r = self
            .thrift_call(PATH_TALK, "getE2EEPublicKey", &args, Some(auth_token), None)
            .await?;
        let key_bytes = r
            .get(&0)
            .and_then(|v| v.field(4))
            .and_then(TVal::as_bytes)
            .ok_or("getE2EEPublicKey không có keyData")?;
        key_bytes
            .try_into()
            .map_err(|_| "keyData getE2EEPublicKey không đủ 32 bytes".to_string())
    }

    async fn negotiate_e2ee_public_key(
        &self,
        auth_token: &str,
        mid: &str,
    ) -> Result<(i32, [u8; 32], i32), String> {
        let mut args = BTreeMap::new();
        args.insert(2, TVal::Str(mid.to_string()));
        let r = self
            .thrift_call(
                PATH_TALK,
                "negotiateE2EEPublicKey",
                &args,
                Some(auth_token),
                None,
            )
            .await?;
        let ok = r.get(&0).ok_or("negotiateE2EEPublicKey trống")?;
        let spec_ver = ok.field(3).and_then(TVal::as_i64).unwrap_or(-1) as i32;
        if spec_ver <= 0 {
            return Err("Đối phương không hỗ trợ E2EE".into());
        }
        let pub_struct = ok.field(2).ok_or("Thiếu publicKey trong negotiateE2EEPublicKey")?;
        let key_id = pub_struct
            .field(2)
            .and_then(TVal::as_i64)
            .ok_or("Thiếu keyId")? as i32;
        let key_bytes = pub_struct
            .field(4)
            .and_then(TVal::as_bytes)
            .ok_or("Thiếu keyData")?;
        let key_arr: [u8; 32] = key_bytes
            .try_into()
            .map_err(|_| "keyData negotiate không đủ 32 bytes".to_string())?;
        Ok((key_id, key_arr, spec_ver))
    }

    async fn resolve_peer_pub_key(
        &self,
        auth_token: &str,
        my_mid: &str,
        mid: &str,
        key_id: i32,
        db: &LineDb,
    ) -> Result<[u8; 32], String> {
        if mid == my_mid {
            if let Some(self_k) = db
                .get_self_e2ee_key(key_id)
                .or_else(|| db.latest_self_e2ee_key())
            {
                return Ok(self_k.pub_key);
            }
        }
        if let Some(cached) = db.get_peer_e2ee_key(mid, key_id) {
            return Ok(cached);
        }
        if let Ok(pk) = self.get_e2ee_public_key(auth_token, mid, key_id).await {
            db.upsert_peer_e2ee_key(mid, key_id, &pk);
            return Ok(pk);
        }
        let (neg_id, pk, _) = self.negotiate_e2ee_public_key(auth_token, mid).await?;
        db.upsert_peer_e2ee_key(mid, neg_id, &pk);
        if neg_id != key_id {
            db.upsert_peer_e2ee_key(mid, key_id, &pk);
        }
        Ok(pk)
    }

    async fn resolve_group_key(
        &self,
        auth_token: &str,
        my_mid: &str,
        chat_id: &str,
        requested_key_id: Option<i32>,
        db: &LineDb,
    ) -> Result<E2eeGroupKey, String> {
        if let Some(kid) = requested_key_id {
            if let Some(cached) = db.get_group_e2ee_key(chat_id, kid) {
                return Ok(cached);
            }
        } else if let Some(cached) = db.latest_group_e2ee_key(chat_id) {
            return Ok(cached);
        }

        let r = if let Some(kid) = requested_key_id {
            let mut args = BTreeMap::new();
            args.insert(2, TVal::I32(2));
            args.insert(3, TVal::Str(chat_id.to_string()));
            args.insert(4, TVal::I32(kid));
            match self
                .thrift_call(
                    PATH_TALK,
                    "getE2EEGroupSharedKey",
                    &args,
                    Some(auth_token),
                    None,
                )
                .await
            {
                Ok(v) => v,
                Err(_) => {
                    let mut fb = BTreeMap::new();
                    fb.insert(2, TVal::I32(2));
                    fb.insert(3, TVal::Str(chat_id.to_string()));
                    self.thrift_call(
                        PATH_TALK,
                        "getLastE2EEGroupSharedKey",
                        &fb,
                        Some(auth_token),
                        None,
                    )
                    .await?
                }
            }
        } else {
            let mut args = BTreeMap::new();
            args.insert(2, TVal::I32(2));
            args.insert(3, TVal::Str(chat_id.to_string()));
            self.thrift_call(
                PATH_TALK,
                "getLastE2EEGroupSharedKey",
                &args,
                Some(auth_token),
                None,
            )
            .await?
        };

        let gk = r.get(&0).ok_or("getE2EEGroupSharedKey trống")?;
        let group_key_id = gk.field(2).and_then(TVal::as_i64).ok_or("Thiếu groupKeyId")? as i32;
        let creator = gk.field(3).and_then(TVal::as_str).unwrap_or("");
        let creator_key_id = gk.field(4).and_then(TVal::as_i64).unwrap_or(0) as i32;
        let receiver_key_id = gk.field(6).and_then(TVal::as_i64).unwrap_or(0) as i32;
        let enc_shared = gk
            .field(7)
            .and_then(TVal::as_bytes)
            .ok_or("Thiếu encryptedSharedKey")?;

        let self_key = db
            .get_self_e2ee_key(receiver_key_id)
            .or_else(|| db.latest_self_e2ee_key())
            .ok_or("Chưa có khoá E2EE cá nhân để mở khoá nhóm")?;
        let creator_pub = self
            .resolve_peer_pub_key(auth_token, my_mid, creator, creator_key_id, db)
            .await?;
        let unwrapped = e2ee::unwrap_group_shared_key(
            &self_key.priv_key,
            &creator_pub,
            enc_shared,
            group_key_id,
        )?;
        db.upsert_group_e2ee_key(chat_id, &unwrapped);
        Ok(unwrapped)
    }

    #[allow(clippy::too_many_arguments)]
    async fn encrypt_payload_for_chat(
        &self,
        auth_token: &str,
        my_mid: &str,
        chat_id: &str,
        content_type: i32,
        payload_json: &str,
        is_group: bool,
        db: &LineDb,
    ) -> Result<Vec<Vec<u8>>, String> {
        let self_key = db
            .latest_self_e2ee_key()
            .ok_or("Chưa có khoá E2EE cá nhân")?;
        let (receiver_key_id, shared, spec_ver) = if !is_group {
            let (rid, peer_pub, spec) = self.negotiate_e2ee_public_key(auth_token, chat_id).await?;
            db.upsert_peer_e2ee_key(chat_id, rid, &peer_pub);
            let s = e2ee::x25519_shared_secret(&self_key.priv_key, &peer_pub, false);
            (rid, s, spec)
        } else {
            let gk = self
                .resolve_group_key(auth_token, my_mid, chat_id, None, db)
                .await?;
            let s = e2ee::x25519_shared_secret(&gk.priv_key, &self_key.pub_key, true);
            (gk.key_id, s, 2)
        };
        e2ee::encrypt_payload_v2(
            self_key.key_id,
            receiver_key_id,
            &shared,
            spec_ver,
            content_type,
            payload_json,
            chat_id,
            my_mid,
        )
    }

    #[allow(clippy::too_many_arguments)]
    async fn encrypt_text_for_chat(
        &self,
        auth_token: &str,
        my_mid: &str,
        chat_id: &str,
        text: &str,
        mention_meta: Option<&str>,
        is_group: bool,
        db: &LineDb,
    ) -> Result<Vec<Vec<u8>>, String> {
        let payload_json = if let Some(m) = mention_meta {
            serde_json::json!({
                "text": text,
                "contentMetadata": { "MENTION": m }
            })
            .to_string()
        } else {
            serde_json::json!({ "text": text }).to_string()
        };
        self.encrypt_payload_for_chat(auth_token, my_mid, chat_id, 0, &payload_json, is_group, db)
            .await
    }

    async fn decrypt_raw_message_if_needed(
        &self,
        auth_token: &str,
        my_mid: &str,
        db: &LineDb,
        raw: &mut RawTalkMessage,
    ) {
        if raw.chunks.len() < 5 || !db.has_self_e2ee_keys() {
            return;
        }
        let Some(sender_key_id) = e2ee::bytes_to_i32_be(&raw.chunks[3]) else {
            return;
        };
        let Some(receiver_key_id) = e2ee::bytes_to_i32_be(&raw.chunks[4]) else {
            return;
        };
        let is_group = raw.to_type != 0 || raw.to.starts_with('c') || raw.to.starts_with('r');
        let is_self = !my_mid.is_empty() && raw.from == my_mid;

        let (priv_key, pub_key) = if !is_group {
            let self_kid = if is_self {
                sender_key_id
            } else {
                receiver_key_id
            };
            let Some(self_k) = db
                .get_self_e2ee_key(self_kid)
                .or_else(|| db.latest_self_e2ee_key())
            else {
                return;
            };
            let peer_mid = if is_self { &raw.to } else { &raw.from };
            let peer_kid = if is_self {
                receiver_key_id
            } else {
                sender_key_id
            };
            let Ok(peer_pub) = self
                .resolve_peer_pub_key(auth_token, my_mid, peer_mid, peer_kid, db)
                .await
            else {
                return;
            };
            (self_k.priv_key, peer_pub)
        } else {
            let Ok(gk) = self
                .resolve_group_key(auth_token, my_mid, &raw.to, Some(receiver_key_id), db)
                .await
            else {
                return;
            };
            let sender_pub = if is_self {
                let Some(self_k) = db
                    .get_self_e2ee_key(sender_key_id)
                    .or_else(|| db.latest_self_e2ee_key())
                else {
                    return;
                };
                self_k.pub_key
            } else {
                let Ok(pk) = self
                    .resolve_peer_pub_key(auth_token, my_mid, &raw.from, sender_key_id, db)
                    .await
                else {
                    return;
                };
                pk
            };
            (gk.priv_key, sender_pub)
        };

        let dec = if raw.spec_version == 2 {
            e2ee::decrypt_message_v2(
                &raw.to,
                &raw.from,
                &raw.chunks,
                &priv_key,
                &pub_key,
                raw.spec_version,
                raw.content_type,
                is_group,
            )
        } else {
            e2ee::decrypt_message_v1(&raw.chunks, &priv_key, &pub_key, is_group)
        };

        if let Ok(val) = dec {
            if let Some(t) = val.get("text").and_then(|v| v.as_str()) {
                if !t.is_empty() {
                    raw.msg.text = t.to_string();
                }
            }
            if raw.content_type == 1 {
                if let Some(km) = val.get("keyMaterial").and_then(|v| v.as_str()) {
                    if !km.is_empty() && !raw.obs_oid.is_empty() {
                        let sid = if raw.obs_sid.is_empty() {
                            "emi"
                        } else {
                            raw.obs_sid.as_str()
                        };
                        raw.msg.media_url = format!(
                            "line-e2ee-img://{}|{}|{}|{}",
                            sid, raw.obs_oid, raw.msg.id, km
                        );
                        raw.msg.text = "[Hình ảnh]".to_string();
                    }
                }
            } else if raw.content_type == 2 {
                if let Some(km) = val.get("keyMaterial").and_then(|v| v.as_str()) {
                    if !km.is_empty() && !raw.obs_oid.is_empty() {
                        let sid = if raw.obs_sid.is_empty() {
                            "emv"
                        } else {
                            raw.obs_sid.as_str()
                        };
                        raw.msg.media_url = format!(
                            "line-e2ee-vid://{}|{}|{}|{}",
                            sid, raw.obs_oid, raw.msg.id, km
                        );
                        raw.msg.text = if raw.duration_ms > 0 {
                            format!("[Video {}]", format_duration_ms(raw.duration_ms))
                        } else {
                            "[Video]".to_string()
                        };
                    }
                }
            } else if raw.content_type == 3 {
                if let Some(km) = val.get("keyMaterial").and_then(|v| v.as_str()) {
                    if !km.is_empty() && !raw.obs_oid.is_empty() {
                        let sid = if raw.obs_sid.is_empty() {
                            "ema"
                        } else {
                            raw.obs_sid.as_str()
                        };
                        raw.msg.media_url = format!(
                            "line-e2ee-aud://{}|{}|{}|{}",
                            sid, raw.obs_oid, raw.msg.id, km
                        );
                        raw.msg.text = if raw.duration_ms > 0 {
                            format!("[Tin nhắn thoại {}]", format_duration_ms(raw.duration_ms))
                        } else {
                            "[Tin nhắn thoại]".to_string()
                        };
                    }
                }
            } else if raw.content_type == 14 {
                let fname = val
                    .get("fileName")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .trim()
                    .to_string();
                if !fname.is_empty() {
                    raw.msg.text = format!("[Tệp] {fname}");
                }
                if let Some(km) = val.get("keyMaterial").and_then(|v| v.as_str()) {
                    if !km.is_empty() && !raw.obs_oid.is_empty() {
                        let sid = if raw.obs_sid.is_empty() {
                            "emf"
                        } else {
                            raw.obs_sid.as_str()
                        };
                        let safe_name = if fname.is_empty() {
                            "file.bin".to_string()
                        } else {
                            fname.replace('|', "_")
                        };
                        raw.msg.media_url = format!(
                            "line-e2ee-file://{}|{}|{}|{}|{}",
                            sid, raw.obs_oid, raw.msg.id, km, safe_name
                        );
                    }
                }
            }
        }
    }

    /// Điền tên người gửi (`sender_name`) cho tin nhắn (đặc biệt hữu ích trong nhóm chat)
    /// từ bảng `line_contacts`, tự gọi `getContacts` 1 lượt cho các MID chưa có cache.
    async fn populate_sender_names(
        &self,
        auth_token: &str,
        my_mid: &str,
        db: &LineDb,
        msgs: &mut [LineMessage],
    ) {
        let mut missing = Vec::new();
        for m in msgs.iter() {
            if m.mine || m.sender_id.is_empty() || m.sender_id == my_mid || !m.sender_name.is_empty() {
                continue;
            }
            if db.get_contact_name(&m.sender_id).is_none()
                && !missing.iter().any(|x| x == &m.sender_id)
            {
                missing.push(m.sender_id.clone());
            }
        }
        if !missing.is_empty() {
            let mut c_args = BTreeMap::new();
            c_args.insert(
                2,
                TVal::List(
                    CT_BINARY,
                    missing.into_iter().take(50).map(TVal::Str).collect(),
                ),
            );
            if let Ok(cr) = self
                .thrift_call(PATH_TALK, "getContacts", &c_args, Some(auth_token), None)
                .await
            {
                if let Some(list) = cr.get(&0).and_then(TVal::as_list) {
                    let mut rows = Vec::new();
                    for c in list {
                        let mid = c.field(1).and_then(TVal::as_str).unwrap_or("");
                        let overridden = c.field(34).and_then(TVal::as_str).unwrap_or("");
                        let display = c.field(22).and_then(TVal::as_str).unwrap_or("");
                        let name = if !overridden.trim().is_empty() {
                            overridden
                        } else {
                            display
                        };
                        let pic = c
                            .field(24)
                            .and_then(TVal::as_str)
                            .filter(|s| !s.is_empty())
                            .or_else(|| c.field(26).and_then(TVal::as_str))
                            .unwrap_or("");
                        if !mid.is_empty() && !name.is_empty() {
                            rows.push((mid.to_string(), name.to_string(), format_line_avatar(pic)));
                        }
                    }
                    db.upsert_contacts(&rows);
                }
            }
        }
        for m in msgs.iter_mut() {
            if !m.mine && m.sender_name.is_empty() && !m.sender_id.is_empty() {
                if let Some(name) = db.get_contact_name(&m.sender_id) {
                    m.sender_name = name;
                }
            }
        }
    }

    /// Tải và giải mã media E2EE (ảnh/video/preview) từ LINE OBS bằng `keyMaterial` + `X-Talk-Meta`.
    pub async fn download_e2ee_obs_media(
        &self,
        auth_token: &str,
        msg_id: &str,
        sid: &str,
        oid: &str,
        key_material_b64: &str,
        preview: bool,
    ) -> Result<Vec<u8>, String> {
        let mut bin = Vec::with_capacity(msg_id.len() + 20);
        bin.push(11);
        bin.extend_from_slice(&4i16.to_be_bytes());
        bin.extend_from_slice(&(msg_id.len() as i32).to_be_bytes());
        bin.extend_from_slice(msg_id.as_bytes());
        bin.push(15);
        bin.extend_from_slice(&27i16.to_be_bytes());
        bin.push(12);
        bin.extend_from_slice(&0i32.to_be_bytes());
        bin.push(0);
        let msg_b64 = base64::engine::general_purpose::STANDARD.encode(bin);
        let talk_meta_json = serde_json::json!({ "message": msg_b64 }).to_string();
        let talk_meta = base64::engine::general_purpose::STANDARD.encode(talk_meta_json.as_bytes());

        let oid_path = if preview {
            format!("{oid}__ud-preview")
        } else {
            oid.to_string()
        };
        let url = format!("{LINE_OBS_HOST}/r/talk/{sid}/{oid_path}");
        let req_timeout = if preview {
            Duration::from_secs(15)
        } else {
            Duration::from_secs(35)
        };
        let resp = self
            .http
            .get(&url)
            .timeout(req_timeout)
            .header("accept", "*/*")
            .header("user-agent", line_user_agent())
            .header("x-line-application", line_app_header())
            .header("x-lal", "vi_VN")
            .header("x-lpv", "1")
            .header("x-lhm", "GET")
            .header("x-line-access", auth_token)
            .header("x-talk-meta", talk_meta)
            .send()
            .await
            .map_err(|e| format!("Lỗi tải media E2EE từ LINE OBS: {e}"))?;
        if !resp.status().is_success() {
            return Err(format!("LINE OBS E2EE trả HTTP {}", resp.status()));
        }
        let enc_bytes = resp
            .bytes()
            .await
            .map_err(|e| format!("Lỗi đọc dữ liệu media E2EE: {e}"))?;
        e2ee::decrypt_media_by_key_material(&enc_bytes, key_material_b64)
    }

    /// Tải hình Sticker PNG thật từ CDN LINE theo `STKID`.
    pub async fn download_sticker_png(&self, stkid: &str) -> Result<Vec<u8>, String> {
        let clean: String = stkid.chars().filter(|c| c.is_ascii_digit()).collect();
        if clean.is_empty() {
            return Err("STKID không hợp lệ".into());
        }
        let urls = [
            format!("https://stickershop.line-scdn.net/stickershop/v1/sticker/{clean}/android/sticker.png"),
            format!("https://stickershop.line-scdn.net/stickershop/v1/sticker/{clean}/iPhone/sticker@2x.png"),
        ];
        for u in urls {
            if let Ok(resp) = self.http.get(&u).timeout(Duration::from_secs(10)).send().await {
                if resp.status().is_success() {
                    if let Ok(bytes) = resp.bytes().await {
                        if bytes.len() > 64 {
                            return Ok(bytes.to_vec());
                        }
                    }
                }
            }
        }
        Err(format!("Không tải được Sticker LINE #{clean}"))
    }

    /// Tải ảnh đại diện (Avatar) liên hệ hoặc nhóm LINE từ `obs.line-scdn.net`.
    pub async fn download_avatar_bytes(&self, url: &str) -> Result<Vec<u8>, String> {
        if !url.starts_with("http") {
            return Err("URL avatar không hợp lệ".into());
        }
        let resp = self
            .http
            .get(url)
            .timeout(Duration::from_secs(10))
            .header("user-agent", line_user_agent())
            .send()
            .await
            .map_err(|e| format!("Lỗi tải avatar LINE: {e}"))?;
        if !resp.status().is_success() {
            return Err(format!("Avatar LINE trả HTTP {}", resp.status()));
        }
        let bytes = resp
            .bytes()
            .await
            .map_err(|e| format!("Lỗi đọc avatar LINE: {e}"))?;
        if bytes.len() < 64 {
            return Err("Avatar LINE rỗng".into());
        }
        Ok(bytes.to_vec())
    }

    /// Tải dữ liệu ảnh của một tin nhắn từ LINE OBS (`https://obs.line-apps.com/r/talk/m/{id}`).
    pub async fn download_message_image(
        &self,
        auth_token: &str,
        message_id: &str,
        preview: bool,
    ) -> Result<Vec<u8>, String> {
        let suffix = if preview { "/preview" } else { "" };
        let url = format!("{LINE_OBS_HOST}/r/talk/m/{message_id}{suffix}");
        let req_timeout = if preview {
            Duration::from_secs(15)
        } else {
            Duration::from_secs(35)
        };
        let resp = self
            .http
            .get(&url)
            .timeout(req_timeout)
            .header("accept", "*/*")
            .header("user-agent", line_user_agent())
            .header("x-line-application", line_app_header())
            .header("x-line-access", auth_token)
            .send()
            .await
            .map_err(|e| format!("Lỗi tải ảnh LINE OBS: {e}"))?;
        if !resp.status().is_success() {
            return Err(format!("LINE OBS trả HTTP {} khi tải ảnh {message_id}", resp.status()));
        }
        let bytes = resp
            .bytes()
            .await
            .map_err(|e| format!("Lỗi đọc dữ liệu ảnh LINE OBS: {e}"))?;
        if bytes.is_empty() {
            return Err("Ảnh LINE OBS rỗng".into());
        }
        Ok(bytes.to_vec())
    }

    /// Tải dữ liệu media (Voice / File thường) từ `/r/talk/m/{msg_id}`.
    pub async fn download_talk_media_bytes(
        &self,
        auth_token: &str,
        msg_id: &str,
    ) -> Result<Vec<u8>, String> {
        self.download_message_image(auth_token, msg_id, false).await
    }

    async fn upload_obs_object(
        &self,
        auth_token: &str,
        obs_path: &str,
        data: &[u8],
        content_type: &str,
        params_json: &serde_json::Value,
    ) -> Result<String, String> {
        let obs_params =
            base64::engine::general_purpose::STANDARD.encode(params_json.to_string().as_bytes());
        let url = format!("{LINE_OBS_HOST}/r/{obs_path}");
        let resp = self
            .http
            .post(&url)
            .header("content-type", content_type)
            .header("accept", "*/*")
            .header("user-agent", line_user_agent())
            .header("x-line-application", line_app_header())
            .header("x-lal", "vi_VN")
            .header("x-lpv", "1")
            .header("x-lhm", "POST")
            .header("x-line-access", auth_token)
            .header("x-obs-params", obs_params)
            .body(data.to_vec())
            .send()
            .await
            .map_err(|e| format!("Lỗi tải tệp lên LINE OBS ({obs_path}): {e}"))?;
        if !resp.status().is_success() {
            return Err(format!(
                "LINE OBS từ chối tải lên ({obs_path}) HTTP {}",
                resp.status()
            ));
        }
        Ok(resp
            .headers()
            .get("x-obs-oid")
            .and_then(|v| v.to_str().ok())
            .unwrap_or("")
            .to_string())
    }

    /// Gửi Ảnh / Video / Tệp có mã hoá đầu cuối E2EE (`uploadMediaByE2EE`: `emi`/`emv`/`emf`).
    /// Hỗ trợ đầy đủ `__ud-preview` (ảnh/video có preview) và `__ud-hash` (video chunked 128KiB).
    #[allow(clippy::too_many_arguments)]
    pub async fn upload_and_send_media_e2ee(
        &self,
        auth_token: &str,
        my_mid: &str,
        chat_id: &str,
        kind: &str,
        raw_bytes: &[u8],
        filename: &str,
        preview_jpg: Option<&[u8]>,
        duration_ms: Option<i64>,
        db: &LineDb,
    ) -> Result<LineMessage, String> {
        if raw_bytes.is_empty() {
            return Err("Dữ liệu tệp gửi rỗng".into());
        }
        let is_group = chat_id.starts_with('c') || chat_id.starts_with('r');
        let (obs_ns, ctype, default_name, is_video, is_image, is_audio) = match kind {
            "video" => ("emv", 2i32, "dpchat_video.mp4", true, false, false),
            "audio" => ("ema", 3i32, "dpchat_voice.m4a", false, false, true),
            "file" => ("emf", 14i32, "dpchat_file.bin", false, false, false),
            _ => ("emi", 1i32, "dpchat.jpg", false, true, false),
        };
        let media_name = if filename.trim().is_empty() {
            default_name.to_string()
        } else {
            filename.trim().to_string()
        };
        let ext = media_name
            .rsplit('.')
            .next()
            .filter(|s| s.len() <= 8)
            .unwrap_or(if is_video {
                "mp4"
            } else if is_audio {
                "m4a"
            } else if is_image {
                "jpg"
            } else {
                "bin"
            })
            .to_ascii_lowercase();

        // 1. Mã hoá dữ liệu media bằng keyMaterial (video dùng chunked HMAC 128KiB)
        let (key_material_b64, encrypted_data, chunk_digests) =
            e2ee::encrypt_media_by_key_material(raw_bytes, None, is_video)?;

        let temp_id = format!("reqid-dpchat-{}", now_ms());
        let main_params = serde_json::json!({
            "type": "file",
            "ver": "2.0",
            "name": media_name,
        });
        let main_ct = if is_video {
            "video/mp4"
        } else {
            "application/octet-stream"
        };
        let oid = self
            .upload_obs_object(
                auth_token,
                &format!("talk/{obs_ns}/{temp_id}"),
                &encrypted_data,
                main_ct,
                &main_params,
            )
            .await?;
        if oid.is_empty() {
            return Err("LINE OBS không trả về x-obs-oid khi tải media E2EE".into());
        }

        // 2. Tải __ud-preview (ảnh hoặc video có ảnh bìa)
        if is_image || (is_video && preview_jpg.is_some()) {
            let preview_enc = if let Some(prev) = preview_jpg {
                let km_raw = base64::engine::general_purpose::STANDARD
                    .decode(&key_material_b64)
                    .map_err(|e| format!("Lỗi giải mã keyMaterial: {e}"))?;
                let (_, penc, _) =
                    e2ee::encrypt_media_by_key_material(prev, Some(&km_raw), false)?;
                penc
            } else {
                encrypted_data.clone()
            };
            let _ = self
                .upload_obs_object(
                    auth_token,
                    &format!("talk/{obs_ns}/{oid}__ud-preview"),
                    &preview_enc,
                    "application/octet-stream",
                    &serde_json::json!({ "type": "file", "ver": "2.0", "name": "preview.jpg" }),
                )
                .await;
        }

        // 3. Tải sidecar __ud-hash cho Video E2EE
        if is_video && !chunk_digests.is_empty() {
            let _ = self
                .upload_obs_object(
                    auth_token,
                    &format!("talk/{obs_ns}/{oid}__ud-hash"),
                    &chunk_digests,
                    "application/octet-stream",
                    &serde_json::json!({ "type": "file", "ver": "2.0", "name": "hash" }),
                )
                .await;
        }

        // 4. Mã hoá payload JSON { keyMaterial, fileName } bằng E2EE v2
        let payload_json = serde_json::json!({
            "keyMaterial": key_material_b64,
            "fileName": media_name,
        })
        .to_string();
        let chunks = self
            .encrypt_payload_for_chat(
                auth_token,
                my_mid,
                chat_id,
                ctype,
                &payload_json,
                is_group,
                db,
            )
            .await?;

        let file_size = if is_video {
            encrypted_data.len().saturating_sub(32)
        } else {
            encrypted_data.len()
        };

        let mut meta_entries: Vec<(TVal, TVal)> = vec![
            (TVal::Str("SID".into()), TVal::Str(obs_ns.into())),
            (TVal::Str("OID".into()), TVal::Str(oid.clone())),
            (TVal::Str("FILE_SIZE".into()), TVal::Str(file_size.to_string())),
            (TVal::Str("e2eeVersion".into()), TVal::Str("2".into())),
        ];
        if is_video {
            meta_entries.push((TVal::Str("e2eeMark".into()), TVal::Str("2".into())));
            meta_entries.push((TVal::Str("contentType".into()), TVal::Str("2".into())));
            if let Some(d) = duration_ms.filter(|d| *d > 0) {
                meta_entries.push((TVal::Str("DURATION".into()), TVal::Str(d.to_string())));
            }
        } else if is_audio {
            meta_entries.push((TVal::Str("e2eeMark".into()), TVal::Str("2".into())));
            meta_entries.push((TVal::Str("contentType".into()), TVal::Str("3".into())));
            if let Some(d) = duration_ms.filter(|d| *d > 0) {
                meta_entries.push((TVal::Str("DURATION".into()), TVal::Str(d.to_string())));
            }
        } else if is_image {
            let mci = serde_json::json!({
                "category": "original",
                "fileSize": file_size,
                "extension": ext,
                "animated": ext == "gif",
            })
            .to_string();
            meta_entries.push((TVal::Str("MEDIA_CONTENT_INFO".into()), TVal::Str(mci)));
        } else {
            meta_entries.push((TVal::Str("FILE_NAME".into()), TVal::Str(media_name.clone())));
        }

        let mut args = BTreeMap::new();
        args.insert(1, TVal::I32((now_ms() & 0x7fff_ffff) as i32));
        args.insert(
            2,
            TVal::struct_from([
                (2, TVal::Str(chat_id.to_string())),
                (3, TVal::I32(if is_group { 2 } else { 0 })),
                (15, TVal::I32(ctype)),
                (18, TVal::Map(CT_BINARY, CT_BINARY, meta_entries)),
                (
                    20,
                    TVal::List(CT_BINARY, chunks.into_iter().map(TVal::Bytes).collect()),
                ),
            ]),
        );

        let r = self
            .thrift_call(PATH_TALK, "sendMessage", &args, Some(auth_token), None)
            .await?;
        let msg_id = r
            .get(&0)
            .and_then(|m| m.field(4))
            .and_then(TVal::as_str)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .unwrap_or_else(|| format!("e2ee_{}", now_ms()));

        let (msg_type, text, media_url) = if is_video {
            (
                "video".to_string(),
                duration_ms
                    .filter(|d| *d > 0)
                    .map(|d| format!("[Video {}]", format_duration_ms(d)))
                    .unwrap_or_else(|| "[Video]".into()),
                format!("line-e2ee-vid://{obs_ns}|{oid}|{msg_id}|{key_material_b64}"),
            )
        } else if is_audio {
            (
                "voice".to_string(),
                duration_ms
                    .filter(|d| *d > 0)
                    .map(|d| format!("[Tin nhắn thoại {}]", format_duration_ms(d)))
                    .unwrap_or_else(|| "[Tin nhắn thoại]".into()),
                format!("line-e2ee-obs-aud://{msg_id}"),
            )
        } else if is_image {
            (
                "image".to_string(),
                "[Hình ảnh]".into(),
                format!("line-e2ee-img://{obs_ns}|{oid}|{msg_id}|{key_material_b64}"),
            )
        } else {
            let safe_name = media_name.replace('|', "_");
            (
                "file".to_string(),
                format!("[Tệp] {media_name}"),
                format!("line-e2ee-file://{obs_ns}|{oid}|{msg_id}|{key_material_b64}|{safe_name}"),
            )
        };

        Ok(LineMessage {
            id: msg_id,
            chat_id: chat_id.to_string(),
            sender_id: my_mid.to_string(),
            sender_name: String::new(),
            mine: true,
            msg_type,
            text,
            media_url,
            ts: now_ms(),
            reply_to_id: String::new(),
            reactions: String::new(),
            unsent: false,
            ..Default::default()
        })
    }

    /// Tải ảnh lên LINE OBS và gửi vào phòng chat: ưu tiên E2EE (`uploadMediaByE2EE`) khi có khoá,
    /// tự fallback sang `uploadObjTalk` thường nếu phòng không bật E2EE.
    pub async fn upload_and_send_image(
        &self,
        auth_token: &str,
        my_mid: &str,
        chat_id: &str,
        img_bytes: &[u8],
        filename: &str,
        db: &LineDb,
    ) -> Result<LineMessage, String> {
        if img_bytes.is_empty() {
            return Err("Tệp ảnh rỗng".into());
        }
        if db.has_self_e2ee_keys() {
            if let Ok(m) = self
                .upload_and_send_media_e2ee(
                    auth_token, my_mid, chat_id, "image", img_bytes, filename, None, None, db,
                )
                .await
            {
                return Ok(m);
            }
        }
        let reqseq = (now_ms() & 0x7fff_ffff) as i64;
        let params_json = serde_json::json!({
            "ver": "2.0",
            "name": if filename.trim().is_empty() { "dpchat.jpg" } else { filename },
            "type": "image",
            "cat": "original",
            "oid": "reqseq",
            "tomid": chat_id,
            "reqseq": reqseq.to_string(),
        });
        let oid = self
            .upload_obs_object(
                auth_token,
                "talk/m/reqseq",
                img_bytes,
                "application/octet-stream",
                &params_json,
            )
            .await?;
        let msg_id = if oid.is_empty() {
            format!("img_{}", now_ms())
        } else {
            oid
        };
        Ok(LineMessage {
            id: msg_id.clone(),
            chat_id: chat_id.to_string(),
            sender_id: my_mid.to_string(),
            sender_name: String::new(),
            mine: true,
            msg_type: "image".into(),
            text: "[Hình ảnh]".into(),
            media_url: format!("line-obs://{msg_id}"),
            ts: now_ms(),
            reply_to_id: String::new(),
            reactions: String::new(),
            unsent: false,
            ..Default::default()
        })
    }

    /// Tải Video hoặc Tệp đính kèm lên LINE: ưu tiên E2EE (`emv`/`emf`), fallback `uploadObjTalk`.
    #[allow(clippy::too_many_arguments)]
    pub async fn upload_and_send_file_or_video(
        &self,
        auth_token: &str,
        my_mid: &str,
        chat_id: &str,
        is_video: bool,
        bytes: &[u8],
        filename: &str,
        duration_ms: Option<i64>,
        db: &LineDb,
    ) -> Result<LineMessage, String> {
        if bytes.is_empty() {
            return Err("Tệp gửi rỗng".into());
        }
        let kind = if is_video { "video" } else { "file" };
        if db.has_self_e2ee_keys() {
            if let Ok(m) = self
                .upload_and_send_media_e2ee(
                    auth_token,
                    my_mid,
                    chat_id,
                    kind,
                    bytes,
                    filename,
                    None,
                    duration_ms,
                    db,
                )
                .await
            {
                return Ok(m);
            }
        }
        let reqseq = (now_ms() & 0x7fff_ffff) as i64;
        let name = if filename.trim().is_empty() {
            if is_video { "dpchat_video.mp4" } else { "dpchat_file.bin" }
        } else {
            filename.trim()
        };
        let params_json = serde_json::json!({
            "ver": "2.0",
            "name": name,
            "type": if is_video { "video" } else { "file" },
            "oid": "reqseq",
            "tomid": chat_id,
            "reqseq": reqseq.to_string(),
        });
        let oid = self
            .upload_obs_object(
                auth_token,
                "talk/m/reqseq",
                bytes,
                if is_video { "video/mp4" } else { "application/octet-stream" },
                &params_json,
            )
            .await?;
        let msg_id = if oid.is_empty() {
            format!("media_{}", now_ms())
        } else {
            oid
        };
        let safe_name = name.replace('|', "_");
        Ok(LineMessage {
            id: msg_id.clone(),
            chat_id: chat_id.to_string(),
            sender_id: my_mid.to_string(),
            sender_name: String::new(),
            mine: true,
            msg_type: kind.to_string(),
            text: if is_video {
                "[Video]".into()
            } else {
                format!("[Tệp] {name}")
            },
            media_url: if is_video {
                format!("line-obs-vid://{msg_id}")
            } else {
                format!("line-obs-file://{msg_id}|{safe_name}")
            },
            ts: now_ms(),
            reply_to_id: String::new(),
            reactions: String::new(),
            unsent: false,
            ..Default::default()
        })
    }

    /// Tải và gửi tin nhắn thoại `.m4a` lên LINE (`contentType = 3`, ưu tiên E2EE `ema`).
    pub async fn upload_and_send_voice_m4a(
        &self,
        auth_token: &str,
        my_mid: &str,
        chat_id: &str,
        m4a_bytes: &[u8],
        duration_ms: i64,
        db: &LineDb,
    ) -> Result<LineMessage, String> {
        if m4a_bytes.is_empty() {
            return Err("Dữ liệu tin nhắn thoại rỗng".into());
        }
        if db.has_self_e2ee_keys() {
            if let Ok(m) = self
                .upload_and_send_media_e2ee(
                    auth_token,
                    my_mid,
                    chat_id,
                    "audio",
                    m4a_bytes,
                    "dpchat_voice.m4a",
                    None,
                    Some(duration_ms.max(500)),
                    db,
                )
                .await
            {
                return Ok(m);
            }
        }
        let reqseq = (now_ms() & 0x7fff_ffff) as i64;
        let params_json = serde_json::json!({
            "ver": "2.0",
            "name": "dpchat_voice.m4a",
            "type": "audio",
            "oid": "reqseq",
            "tomid": chat_id,
            "reqseq": reqseq.to_string(),
            "duration": duration_ms.max(500),
        });
        let oid = self
            .upload_obs_object(
                auth_token,
                "talk/m/reqseq",
                m4a_bytes,
                "audio/mp4",
                &params_json,
            )
            .await?;
        let msg_id = if oid.is_empty() {
            format!("aud_{}", now_ms())
        } else {
            oid
        };
        Ok(LineMessage {
            id: msg_id.clone(),
            chat_id: chat_id.to_string(),
            sender_id: my_mid.to_string(),
            sender_name: String::new(),
            mine: true,
            msg_type: "voice".into(),
            text: format!("[Tin nhắn thoại {}]", format_duration_ms(duration_ms.max(500))),
            media_url: format!("line-obs-aud://{msg_id}"),
            ts: now_ms(),
            ..Default::default()
        })
    }

    /// Đồng bộ sự kiện mới nhất trực tiếp từ `SyncService::sync` (`/SYNC4`) và tự giải mã E2EE.
    /// Trả về `(max_revision, LinePollBatch)` gồm cả tin mới lẫn các tin bị thu hồi/xoá (`op 132/133`).
    pub async fn fetch_operations(
        &self,
        auth_token: &str,
        my_mid: &str,
        local_rev: i64,
        db: &LineDb,
    ) -> Result<(i64, LinePollBatch), String> {
        let mut args = BTreeMap::new();
        args.insert(
            1,
            TVal::struct_from([(1, TVal::I64(local_rev)), (2, TVal::I32(50))]),
        );
        let r = self
            .thrift_call(PATH_SYNC, "sync", &args, Some(auth_token), Some(15_000))
            .await?;
        let Some(ok) = r.get(&0) else {
            return Ok((local_rev, LinePollBatch::default()));
        };
        let mut max_rev = local_rev;
        // fullSyncResponse nằm ở field 2 -> nextRevision ở field 3 (hoặc field 1)
        if let Some(full_sync) = ok.field(2) {
            if let Some(nr) = full_sync
                .field(3)
                .and_then(TVal::as_i64)
                .or_else(|| full_sync.field(1).and_then(TVal::as_i64))
            {
                if nr > max_rev {
                    max_rev = nr;
                }
            }
        }
        let mut msgs = Vec::new();
        let mut unsent_ids = Vec::new();
        let mut affected_chats = Vec::new();
        // operationResponse nằm ở field 1 -> operations ở field 1
        if let Some(ops) = ok
            .field(1)
            .and_then(|op_resp| op_resp.field(1))
            .and_then(TVal::as_list)
        {
            for op in ops {
                if let Some(rev) = op.field(1).and_then(TVal::as_i64) {
                    if rev > max_rev {
                        max_rev = rev;
                    }
                }
                let op_type = op.field(3).and_then(TVal::as_i64).unwrap_or(0);
                // 25 = SEND_MESSAGE, 26 = RECEIVE_MESSAGE
                if matches!(op_type, 25 | 26) {
                    if let Some(m) = op.field(20) {
                        let mut raw = parse_raw_talk_message(m, my_mid, "");
                        self.decrypt_raw_message_if_needed(auth_token, my_mid, db, &mut raw)
                            .await;
                        if !raw.msg.chat_id.is_empty()
                            && !affected_chats.iter().any(|c| c == &raw.msg.chat_id)
                        {
                            affected_chats.push(raw.msg.chat_id.clone());
                        }
                        msgs.push(raw.msg);
                    }
                } else if matches!(op_type, 132 | 133) {
                    // 132 = DESTROY_MESSAGE (chính mình thu hồi từ thiết bị khác)
                    // 133 = NOTIFIED_DESTROY_MESSAGE (đối phương thu hồi tin nhắn)
                    // Thrift: param1 (field 10) = chat_id, param2 (field 11) = msg_id
                    let param1 = op.field(10).and_then(TVal::as_str).unwrap_or("").trim();
                    let param2 = op.field(11).and_then(TVal::as_str).unwrap_or("").trim();
                    let destroyed_id = if !param2.is_empty() { param2 } else { param1 };
                    if !destroyed_id.is_empty() {
                        let db_cid = db.mark_message_unsent(destroyed_id);
                        if !unsent_ids.iter().any(|id| id == destroyed_id) {
                            unsent_ids.push(destroyed_id.to_string());
                        }
                        let cid = db_cid.unwrap_or_else(|| {
                            if !param1.is_empty() && param1 != destroyed_id {
                                param1.to_string()
                            } else {
                                String::new()
                            }
                        });
                        if !cid.is_empty() && !affected_chats.iter().any(|c| c == &cid) {
                            affected_chats.push(cid);
                        }
                    }
                }
            }
        }
        self.populate_sender_names(auth_token, my_mid, db, &mut msgs)
            .await;
        Ok((
            max_rev,
            LinePollBatch {
                incoming: msgs,
                unsent_ids,
                affected_chats,
            },
        ))
    }

    // ==================== ALBUM ẢNH LINE (MoaService) ====================

    /// Cấp `X-Line-ChannelToken` (field 5) cho dịch vụ Album LINE (`channelId = 1375220249`).
    pub async fn get_album_channel_token(&self, auth_token: &str) -> Result<String, String> {
        let mut args = BTreeMap::new();
        args.insert(1, TVal::Str(MOA_CHANNEL_ID.to_string()));
        let r = self
            .thrift_call(
                PATH_CHANNEL,
                "approveChannelAndIssueChannelToken",
                &args,
                Some(auth_token),
                None,
            )
            .await?;
        let ok = r.get(&0).ok_or("Không nhận được phản hồi ChannelToken Album")?;
        let token = ok
            .field(5)
            .and_then(TVal::as_str)
            .filter(|s| !s.is_empty())
            .or_else(|| ok.field(1).and_then(TVal::as_str))
            .unwrap_or("")
            .to_string();
        if token.is_empty() {
            return Err("Không lấy được channelAccessToken cho Album LINE".into());
        }
        Ok(token)
    }

    /// Lấy danh sách Album ảnh LINE:
    /// - Khi lọc theo 1 phòng cụ thể (`chat_id_filter = Some(cid)`): gọi thẳng `GET /ext/album/api/v6/albums`
    ///   kèm header `x-line-chat-id` để lấy đầy đủ Album của phòng đó.
    /// - Khi xem Album tổng (`None` hoặc rỗng): gọi `GET /ext/album/moa/v2/albums`.
    pub async fn fetch_albums(
        &self,
        auth_token: &str,
        my_mid: &str,
        chat_id_filter: Option<&str>,
    ) -> Result<Vec<LineAlbum>, String> {
        let ch_tok = self.get_album_channel_token(auth_token).await?;
        let room_filter = chat_id_filter.map(str::trim).filter(|s| !s.is_empty());
        let url = if room_filter.is_some() {
            format!("{LINE_HOST}{PATH_ALBUM_LIST_ROOM}")
        } else {
            format!("{LINE_HOST}/ext/album/moa/v2/albums?cursor=&orderBy=createTimeDesc&include=")
        };
        let mut req = self
            .http
            .post(&url)
            .header("accept", "application/json")
            .header("content-type", "application/json; charset=UTF-8")
            .header("user-agent", line_user_agent())
            .header("x-line-application", line_app_header())
            .header("x-lal", "vi_VN")
            .header("x-lpv", "1")
            .header("x-lhm", "GET")
            .header("x-line-access", auth_token)
            .header("x-line-channeltoken", ch_tok)
            .header("x-line-mid", my_mid);
        if let Some(cid) = room_filter {
            req = req.header("x-line-chat-id", cid);
        }
        let resp = req
            .body(Vec::new())
            .send()
            .await
            .map_err(|e| format!("Lỗi tải danh sách Album LINE: {e}"))?;
        if !resp.status().is_success() {
            return Err(format!("LINE Album trả HTTP {}", resp.status()));
        }
        let raw = resp
            .bytes()
            .await
            .map_err(|e| format!("Lỗi đọc phản hồi Album LINE: {e}"))?;
        let val: serde_json::Value = serde_json::from_slice(&raw)
            .map_err(|e| format!("Lỗi đọc JSON Album LINE: {e}"))?;
        check_album_json_ok(&val, "LINE Album lỗi")?;
        let items = val
            .get("result")
            .and_then(|r| r.get("albums"))
            .and_then(|a| a.as_array())
            .cloned()
            .unwrap_or_default();
        let mut out = Vec::new();
        for a in items {
            let album_id = json_id_str(a.get("albumId"));
            let mut chat_id = a
                .get("chatId")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();
            if album_id.is_empty() {
                continue;
            }
            if let Some(filter) = room_filter {
                if chat_id.is_empty() {
                    chat_id = filter.to_string();
                } else if chat_id != filter {
                    continue;
                }
            }
            let title = a
                .get("title")
                .and_then(|v| v.as_str())
                .unwrap_or("Album không tên")
                .to_string();
            let photo_count = a
                .get("photoCount")
                .and_then(|v| v.as_u64())
                .unwrap_or(0) as usize;
            let create_time = a.get("createTime").and_then(|v| v.as_i64()).unwrap_or(0);
            let update_time = a.get("updateTime").and_then(|v| v.as_i64()).unwrap_or(0);
            out.push(LineAlbum {
                album_id,
                chat_id,
                title,
                photo_count,
                create_time,
                update_time,
            });
        }
        Ok(out)
    }

    /// Lấy danh sách ảnh trong một Album LINE cụ thể (`/ext/album/api/v6/albums/{album_id}/photos`).
    pub async fn fetch_album_photos(
        &self,
        auth_token: &str,
        my_mid: &str,
        chat_id: &str,
        album_id: &str,
    ) -> Result<Vec<LineAlbumPhoto>, String> {
        let ch_tok = self.get_album_channel_token(auth_token).await?;
        let aid_enc = url_encode_component(album_id);
        let url = format!(
            "{LINE_HOST}/ext/album/api/v6/albums/{aid_enc}/photos?cursor=&pageSize=100&orderBy=createTimeDesc&include=all&filterType="
        );
        let resp = self
            .http
            .post(&url)
            .header("accept", "application/json")
            .header("content-type", "application/json; charset=UTF-8")
            .header("user-agent", line_user_agent())
            .header("x-line-application", line_app_header())
            .header("x-lal", "vi_VN")
            .header("x-lpv", "1")
            .header("x-lhm", "GET")
            .header("x-line-access", auth_token)
            .header("x-line-channeltoken", ch_tok)
            .header("x-line-mid", my_mid)
            .header("x-line-chat-id", chat_id)
            .body(Vec::new())
            .send()
            .await
            .map_err(|e| format!("Lỗi tải danh sách ảnh Album LINE: {e}"))?;
        if !resp.status().is_success() {
            return Err(format!("LINE Album photos trả HTTP {}", resp.status()));
        }
        let raw = resp
            .bytes()
            .await
            .map_err(|e| format!("Lỗi đọc phản hồi ảnh Album LINE: {e}"))?;
        let val: serde_json::Value = serde_json::from_slice(&raw)
            .map_err(|e| format!("Lỗi đọc JSON ảnh Album LINE: {e}"))?;
        let code = val.get("code").and_then(|v| v.as_i64()).unwrap_or(0);
        if code != 0 {
            let msg = val
                .get("message")
                .and_then(|v| v.as_str())
                .unwrap_or("Không thể mở ảnh trong Album");
            return Err(format!("LINE Album photos lỗi (code={code}): {msg}"));
        }
        let items = val
            .get("result")
            .and_then(|r| r.get("photos"))
            .and_then(|a| a.as_array())
            .cloned()
            .unwrap_or_default();
        let mut out = Vec::new();
        for p in items {
            let obs_res = p.get("obsResourceId");
            let oid = p
                .get("oid")
                .and_then(|v| v.as_str())
                .filter(|s| !s.is_empty())
                .or_else(|| obs_res.and_then(|o| o.get("oid")).and_then(|v| v.as_str()))
                .unwrap_or("")
                .to_string();
            if oid.is_empty() {
                continue;
            }
            let sid = obs_res
                .and_then(|o| o.get("sid"))
                .and_then(|v| v.as_str())
                .unwrap_or("a");
            let rtype = p
                .get("resourceType")
                .and_then(|v| v.as_str())
                .unwrap_or("");
            let is_video = sid == "v" || rtype.eq_ignore_ascii_case("VIDEO");
            let id = json_id_str(p.get("photoId").or_else(|| p.get("id")));
            let width = p.get("width").and_then(|v| v.as_u64()).unwrap_or(0) as u32;
            let height = p.get("height").and_then(|v| v.as_u64()).unwrap_or(0) as u32;
            let shot_time = p.get("shotTime").and_then(|v| v.as_i64()).unwrap_or(0);
            let owner_mid = p
                .get("ownerMid")
                .or_else(|| p.get("createUserMid"))
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();
            out.push(LineAlbumPhoto {
                id: if id.is_empty() { oid.clone() } else { id },
                oid,
                is_video,
                width,
                height,
                shot_time,
                owner_mid,
            });
        }
        Ok(out)
    }

    /// Tải dữ liệu gốc một ảnh/video trong Album LINE (`/oa/r/album/{a|v}/{oid}`).
    pub async fn download_album_photo(
        &self,
        auth_token: &str,
        chat_id: &str,
        album_id: &str,
        oid: &str,
        is_video: bool,
    ) -> Result<Vec<u8>, String> {
        let ch_tok = self.get_album_channel_token(auth_token).await?;
        let prefix = if is_video { "album/v" } else { "album/a" };
        let oid_enc = url_encode_component(oid);
        let url = format!("{LINE_HOST}/oa/r/{prefix}/{oid_enc}");
        let req_timeout = if is_video {
            Duration::from_secs(45)
        } else {
            Duration::from_secs(18)
        };
        let resp = self
            .http
            .post(&url)
            .timeout(req_timeout)
            .header("accept", "*/*")
            .header("user-agent", line_user_agent())
            .header("x-line-application", line_app_header())
            .header("x-lal", "vi_VN")
            .header("x-lpv", "1")
            .header("x-lhm", "GET")
            .header("x-line-access", auth_token)
            .header("x-line-channeltoken", ch_tok)
            .header("x-line-album", album_id)
            .header("x-line-mid", chat_id)
            .body(Vec::new())
            .send()
            .await
            .map_err(|e| format!("Lỗi tải ảnh Album LINE: {e}"))?;
        if !resp.status().is_success() {
            return Err(format!("LINE Album OBS trả HTTP {}", resp.status()));
        }
        let bytes = resp
            .bytes()
            .await
            .map_err(|e| format!("Lỗi đọc dữ liệu ảnh Album LINE: {e}"))?;
        if bytes.is_empty() {
            return Err("Dữ liệu ảnh Album LINE rỗng".into());
        }
        Ok(bytes.to_vec())
    }

    /// Tạo Album mới trong phòng chat LINE (`POST /ext/album/api/v6/albums/create`).
    pub async fn create_album(
        &self,
        auth_token: &str,
        my_mid: &str,
        chat_id: &str,
        title: &str,
    ) -> Result<LineAlbum, String> {
        let clean = title.trim();
        if clean.is_empty() {
            return Err("Tên Album không được để trống".into());
        }
        let ch_tok = self.get_album_channel_token(auth_token).await?;
        let url = format!("{LINE_HOST}{PATH_ALBUM_CREATE}");
        let body = serde_json::json!({ "title": clean }).to_string();
        let resp = self
            .http
            .post(&url)
            .header("accept", "application/json")
            .header("content-type", "application/json; charset=UTF-8")
            .header("user-agent", line_user_agent())
            .header("x-line-application", line_app_header())
            .header("x-lal", "vi_VN")
            .header("x-lpv", "1")
            .header("x-lhm", "POST")
            .header("x-line-access", auth_token)
            .header("x-line-channeltoken", ch_tok)
            .header("x-line-mid", my_mid)
            .header("x-line-chat-id", chat_id)
            .body(body)
            .send()
            .await
            .map_err(|e| format!("Lỗi tạo Album LINE: {e}"))?;
        if !resp.status().is_success() {
            return Err(format!("LINE tạo Album trả HTTP {}", resp.status()));
        }
        let raw = resp
            .bytes()
            .await
            .map_err(|e| format!("Lỗi đọc phản hồi tạo Album LINE: {e}"))?;
        let val: serde_json::Value = serde_json::from_slice(&raw)
            .map_err(|e| format!("Lỗi JSON tạo Album LINE: {e}"))?;
        check_album_json_ok(&val, "LINE tạo Album lỗi")?;
        let aid = extract_created_album_id(&val);
        if aid.is_empty() {
            return Err("LINE không trả về mã Album mới".into());
        }
        let now = now_ms();
        Ok(LineAlbum {
            album_id: aid,
            chat_id: chat_id.to_string(),
            title: clean.to_string(),
            photo_count: 0,
            create_time: now,
            update_time: now,
        })
    }

    /// Tải ảnh từ máy tính thêm vào một Album LINE (`OBS /oa/r/album/a/{temp_oid}` + đăng ký vào Album).
    pub async fn upload_album_photo(
        &self,
        auth_token: &str,
        my_mid: &str,
        chat_id: &str,
        album_id: &str,
        img_bytes: &[u8],
        filename: &str,
    ) -> Result<String, String> {
        if img_bytes.is_empty() {
            return Err("Tệp ảnh rỗng".into());
        }
        let ch_tok = self.get_album_channel_token(auth_token).await?;
        let temp_oid = format!("dpchat_alb_{}", now_ms());
        let name = if filename.trim().is_empty() {
            "photo.jpg"
        } else {
            filename.trim()
        };
        let obs_params = base64::engine::general_purpose::STANDARD.encode(
            serde_json::json!({
                "ver": "2.0",
                "name": name,
                "type": "image",
                "oid": temp_oid,
            })
            .to_string()
            .as_bytes(),
        );
        let obs_url = format!("{LINE_HOST}/oa/r/album/a/{temp_oid}");
        let resp = self
            .http
            .post(&obs_url)
            .header("content-type", "application/octet-stream")
            .header("accept", "*/*")
            .header("user-agent", line_user_agent())
            .header("x-line-application", line_app_header())
            .header("x-lal", "vi_VN")
            .header("x-lpv", "1")
            .header("x-lhm", "POST")
            .header("x-line-access", auth_token)
            .header("x-line-channeltoken", &ch_tok)
            .header("x-line-album", album_id)
            .header("x-line-mid", chat_id)
            .header("x-obs-params", obs_params)
            .body(img_bytes.to_vec())
            .send()
            .await
            .map_err(|e| format!("Lỗi tải ảnh lên OBS Album LINE: {e}"))?;
        if !resp.status().is_success() {
            return Err(format!("LINE Album OBS upload trả HTTP {}", resp.status()));
        }
        let oid = resp
            .headers()
            .get("x-obs-oid")
            .and_then(|v| v.to_str().ok())
            .filter(|s| !s.is_empty())
            .unwrap_or(&temp_oid)
            .to_string();

        // Đăng ký ảnh vào Album (`POST /ext/album/api/v6/albums/{album_id}/photos/create`)
        let aid_enc = url_encode_component(album_id);
        let reg_url = format!("{LINE_HOST}/ext/album/api/v6/albums/{aid_enc}/photos/create");
        let reg_body = serde_json::json!({
            "photos": [{
                "oid": oid,
                "obsResourceId": { "svc": "album", "sid": "a", "oid": oid },
                "resourceType": "IMAGE",
            }]
        })
        .to_string();
        let reg_resp = self
            .http
            .post(&reg_url)
            .header("accept", "application/json")
            .header("content-type", "application/json; charset=UTF-8")
            .header("user-agent", line_user_agent())
            .header("x-line-application", line_app_header())
            .header("x-lal", "vi_VN")
            .header("x-lpv", "1")
            .header("x-lhm", "POST")
            .header("x-line-access", auth_token)
            .header("x-line-channeltoken", &ch_tok)
            .header("x-line-mid", my_mid)
            .header("x-line-chat-id", chat_id)
            .body(reg_body)
            .send()
            .await
            .map_err(|e| format!("Lỗi gắn ảnh vào Album LINE: {e}"))?;
        if !reg_resp.status().is_success() {
            return Err(format!("Đăng ký ảnh Album LINE trả HTTP {}", reg_resp.status()));
        }
        let reg_raw = reg_resp
            .bytes()
            .await
            .map_err(|e| format!("Lỗi đọc phản hồi gắn ảnh Album LINE: {e}"))?;
        if !reg_raw.is_empty() {
            let reg_val: serde_json::Value = serde_json::from_slice(&reg_raw)
                .map_err(|e| format!("Lỗi JSON gắn ảnh Album LINE: {e}"))?;
            check_album_json_ok(&reg_val, "Đăng ký ảnh Album LINE lỗi")?;
        }
        Ok(oid)
    }

    /// Đổi tên một Album LINE (`/ext/album/api/v6/albums/{album_id}/title`).
    pub async fn rename_album(
        &self,
        auth_token: &str,
        my_mid: &str,
        chat_id: &str,
        album_id: &str,
        new_title: &str,
    ) -> Result<(), String> {
        let clean = new_title.trim();
        if clean.is_empty() {
            return Err("Tên Album mới không được để trống".into());
        }
        let ch_tok = self.get_album_channel_token(auth_token).await?;
        let aid_enc = url_encode_component(album_id);
        let body = serde_json::json!({ "title": clean }).to_string();
        let candidates = [
            (
                format!("{LINE_HOST}/ext/album/api/v6/albums/{aid_enc}/title"),
                "PUT",
            ),
            (
                format!("{LINE_HOST}/ext/album/api/v6/albums/{aid_enc}/updateTitle"),
                "POST",
            ),
            (
                format!("{LINE_HOST}/ext/album/api/v6/albums/{aid_enc}"),
                "PUT",
            ),
        ];
        let mut last_err = "Không đổi được tên Album LINE".to_string();
        for (url, lhm) in candidates {
            let resp = self
                .http
                .post(&url)
                .header("accept", "application/json")
                .header("content-type", "application/json; charset=UTF-8")
                .header("user-agent", line_user_agent())
                .header("x-line-application", line_app_header())
                .header("x-lal", "vi_VN")
                .header("x-lpv", "1")
                .header("x-lhm", lhm)
                .header("x-line-access", auth_token)
                .header("x-line-channeltoken", &ch_tok)
                .header("x-line-mid", my_mid)
                .header("x-line-chat-id", chat_id)
                .body(body.clone())
                .send()
                .await
                .map_err(|e| format!("Lỗi đổi tên Album LINE: {e}"))?;
            if resp.status().as_u16() == 404 || resp.status().as_u16() == 405 {
                last_err = format!("HTTP {}", resp.status());
                continue;
            }
            if !resp.status().is_success() {
                return Err(format!("LINE đổi tên Album trả HTTP {}", resp.status()));
            }
            let raw = resp.bytes().await.unwrap_or_default();
            if !raw.is_empty() {
                if let Ok(val) = serde_json::from_slice::<serde_json::Value>(&raw) {
                    check_album_json_ok(&val, "Đổi tên Album LINE lỗi")?;
                }
            }
            return Ok(());
        }
        Err(format!("Không đổi được tên Album LINE ({last_err})"))
    }

    /// Xoá hoàn toàn một Album LINE (`/ext/album/api/v6/albums/{album_id}/delete`).
    pub async fn delete_album(
        &self,
        auth_token: &str,
        my_mid: &str,
        chat_id: &str,
        album_id: &str,
    ) -> Result<(), String> {
        let ch_tok = self.get_album_channel_token(auth_token).await?;
        let aid_enc = url_encode_component(album_id);
        let candidates = [
            (
                format!("{LINE_HOST}/ext/album/api/v6/albums/{aid_enc}/delete"),
                "POST",
            ),
            (
                format!("{LINE_HOST}/ext/album/api/v6/albums/{aid_enc}"),
                "DELETE",
            ),
        ];
        let mut last_err = "Không xoá được Album LINE".to_string();
        for (url, lhm) in candidates {
            let resp = self
                .http
                .post(&url)
                .header("accept", "application/json")
                .header("content-type", "application/json; charset=UTF-8")
                .header("user-agent", line_user_agent())
                .header("x-line-application", line_app_header())
                .header("x-lal", "vi_VN")
                .header("x-lpv", "1")
                .header("x-lhm", lhm)
                .header("x-line-access", auth_token)
                .header("x-line-channeltoken", &ch_tok)
                .header("x-line-mid", my_mid)
                .header("x-line-chat-id", chat_id)
                .body("{}")
                .send()
                .await
                .map_err(|e| format!("Lỗi xoá Album LINE: {e}"))?;
            if resp.status().as_u16() == 404 || resp.status().as_u16() == 405 {
                last_err = format!("HTTP {}", resp.status());
                continue;
            }
            if !resp.status().is_success() {
                return Err(format!("LINE xoá Album trả HTTP {}", resp.status()));
            }
            let raw = resp.bytes().await.unwrap_or_default();
            if !raw.is_empty() {
                if let Ok(val) = serde_json::from_slice::<serde_json::Value>(&raw) {
                    check_album_json_ok(&val, "Xoá Album LINE lỗi")?;
                }
            }
            return Ok(());
        }
        Err(format!("Không xoá được Album LINE ({last_err})"))
    }

    /// Xoá một hoặc nhiều ảnh trong Album LINE (`/ext/album/api/v6/albums/{album_id}/photos/delete`).
    pub async fn delete_album_photos(
        &self,
        auth_token: &str,
        my_mid: &str,
        chat_id: &str,
        album_id: &str,
        photo_ids: &[String],
    ) -> Result<(), String> {
        if photo_ids.is_empty() {
            return Ok(());
        }
        let ch_tok = self.get_album_channel_token(auth_token).await?;
        let aid_enc = url_encode_component(album_id);
        let url = format!("{LINE_HOST}/ext/album/api/v6/albums/{aid_enc}/photos/delete");
        let id_vals: Vec<serde_json::Value> = photo_ids
            .iter()
            .map(|id| {
                if let Ok(n) = id.trim().parse::<i64>() {
                    serde_json::Value::Number(n.into())
                } else {
                    serde_json::Value::String(id.clone())
                }
            })
            .collect();
        let bodies = [
            serde_json::json!({ "photoIds": id_vals }).to_string(),
            serde_json::json!({
                "photos": id_vals.iter().map(|v| serde_json::json!({ "id": v })).collect::<Vec<_>>()
            })
            .to_string(),
        ];
        let mut last_err = "Không xoá được ảnh trong Album LINE".to_string();
        for body in bodies {
            let resp = self
                .http
                .post(&url)
                .header("accept", "application/json")
                .header("content-type", "application/json; charset=UTF-8")
                .header("user-agent", line_user_agent())
                .header("x-line-application", line_app_header())
                .header("x-lal", "vi_VN")
                .header("x-lpv", "1")
                .header("x-lhm", "POST")
                .header("x-line-access", auth_token)
                .header("x-line-channeltoken", &ch_tok)
                .header("x-line-mid", my_mid)
                .header("x-line-chat-id", chat_id)
                .body(body)
                .send()
                .await
                .map_err(|e| format!("Lỗi xoá ảnh Album LINE: {e}"))?;
            if !resp.status().is_success() {
                last_err = format!("HTTP {}", resp.status());
                continue;
            }
            let raw = resp.bytes().await.unwrap_or_default();
            if raw.is_empty() {
                return Ok(());
            }
            if let Ok(val) = serde_json::from_slice::<serde_json::Value>(&raw) {
                match check_album_json_ok(&val, "Xoá ảnh Album LINE lỗi") {
                    Ok(()) => return Ok(()),
                    Err(e) => last_err = e,
                }
            }
        }
        Err(last_err)
    }

    // ==================== DANH BẠ & THÀNH VIÊN NHÓM (Pha C) ====================

    /// Tải toàn bộ danh bạ bạn bè LINE (`getAllContactIds` + `getContacts`) và lưu vào `line_contacts`.
    pub async fn fetch_all_contacts(
        &self,
        auth_token: &str,
        db: &LineDb,
    ) -> Result<Vec<LineContact>, String> {
        let mut args = BTreeMap::new();
        args.insert(1, TVal::I32(0));
        let r = self
            .thrift_call(PATH_TALK, "getAllContactIds", &args, Some(auth_token), None)
            .await?;
        let mids: Vec<String> = r
            .get(&0)
            .and_then(TVal::as_list)
            .map(|l| {
                l.iter()
                    .filter_map(TVal::as_str)
                    .filter(|s| !s.is_empty())
                    .map(str::to_string)
                    .collect()
            })
            .unwrap_or_default();
        if mids.is_empty() {
            return Ok(db.list_contacts());
        }
        let mut out = Vec::new();
        for chunk in mids.chunks(50) {
            let mut c_args = BTreeMap::new();
            c_args.insert(
                2,
                TVal::List(
                    CT_BINARY,
                    chunk.iter().map(|s| TVal::Str(s.clone())).collect(),
                ),
            );
            if let Ok(c_res) = self
                .thrift_call(PATH_TALK, "getContacts", &c_args, Some(auth_token), None)
                .await
            {
                if let Some(contacts) = c_res.get(&0).and_then(TVal::as_list) {
                    let mut batch = Vec::new();
                    for ct in contacts {
                        let mid = ct.field(1).and_then(TVal::as_str).unwrap_or("").to_string();
                        if mid.is_empty() {
                            continue;
                        }
                        let name = ct
                            .field(34)
                            .and_then(TVal::as_str)
                            .filter(|s| !s.is_empty())
                            .or_else(|| ct.field(22).and_then(TVal::as_str))
                            .unwrap_or(&mid)
                            .to_string();
                        let pic = ct
                            .field(24)
                            .and_then(TVal::as_str)
                            .map(format_line_avatar)
                            .unwrap_or_default();
                        batch.push((mid.clone(), name.clone(), pic.clone()));
                        out.push(LineContact {
                            mid,
                            name,
                            avatar: pic,
                        });
                    }
                    db.upsert_contacts(&batch);
                }
            }
        }
        out.sort_by(|a, b| a.name.to_lowercase().cmp(&b.name.to_lowercase()));
        Ok(out)
    }

    /// Lấy danh sách thành viên của một nhóm LINE (`getChats(withMembers=true)` + `getContacts`).
    pub async fn fetch_group_members(
        &self,
        auth_token: &str,
        chat_id: &str,
        db: &LineDb,
    ) -> Result<Vec<LineContact>, String> {
        let mut args = BTreeMap::new();
        args.insert(
            1,
            TVal::struct_from([
                (1, TVal::List(CT_BINARY, vec![TVal::Str(chat_id.to_string())])),
                (2, TVal::Bool(true)),
                (3, TVal::Bool(false)),
            ]),
        );
        args.insert(2, TVal::I32(0));
        let r = self
            .thrift_call(PATH_TALK, "getChats", &args, Some(auth_token), None)
            .await?;
        let mut member_mids: Vec<String> = Vec::new();
        if let Some(chats) = r.get(&0).and_then(|v| v.field(1)).and_then(TVal::as_list) {
            for ch in chats {
                // Chat.extra (field 8) -> groupExtra (field 1) -> memberMids (field 4: Map<String, i64>)
                if let Some(group_extra) = ch.field(8).and_then(|e| e.field(1)) {
                    if let Some(TVal::Map(_, _, entries)) = group_extra.field(4) {
                        for (k, _) in entries {
                            if let Some(m) = k.as_str() {
                                if !m.is_empty() && !member_mids.iter().any(|x| x == m) {
                                    member_mids.push(m.to_string());
                                }
                            }
                        }
                    }
                    // Creator mid (field 1) nếu chưa có
                    if let Some(creator) = group_extra.field(1).and_then(TVal::as_str) {
                        if !creator.is_empty() && !member_mids.iter().any(|x| x == creator) {
                            member_mids.push(creator.to_string());
                        }
                    }
                }
            }
        }
        if member_mids.is_empty() {
            return Ok(Vec::new());
        }
        let mut out = Vec::new();
        for chunk in member_mids.chunks(50) {
            let mut c_args = BTreeMap::new();
            c_args.insert(
                2,
                TVal::List(
                    CT_BINARY,
                    chunk.iter().map(|s| TVal::Str(s.clone())).collect(),
                ),
            );
            if let Ok(c_res) = self
                .thrift_call(PATH_TALK, "getContacts", &c_args, Some(auth_token), None)
                .await
            {
                if let Some(contacts) = c_res.get(&0).and_then(TVal::as_list) {
                    let mut batch = Vec::new();
                    for ct in contacts {
                        let mid = ct.field(1).and_then(TVal::as_str).unwrap_or("").to_string();
                        if mid.is_empty() {
                            continue;
                        }
                        let name = ct
                            .field(34)
                            .and_then(TVal::as_str)
                            .filter(|s| !s.is_empty())
                            .or_else(|| ct.field(22).and_then(TVal::as_str))
                            .unwrap_or(&mid)
                            .to_string();
                        let pic = ct
                            .field(24)
                            .and_then(TVal::as_str)
                            .map(format_line_avatar)
                            .unwrap_or_default();
                        batch.push((mid.clone(), name.clone(), pic.clone()));
                        out.push(LineContact {
                            mid,
                            name,
                            avatar: pic,
                        });
                    }
                    db.upsert_contacts(&batch);
                }
            }
        }
        // Bổ sung các MID không nằm trong danh bạ (ví dụ chính mình hoặc người chưa kết bạn)
        for m in member_mids {
            if !out.iter().any(|c| c.mid == m) {
                let name = db.get_contact_name(&m).unwrap_or_else(|| m.clone());
                out.push(LineContact {
                    mid: m,
                    name,
                    avatar: String::new(),
                });
            }
        }
        out.sort_by(|a, b| a.name.to_lowercase().cmp(&b.name.to_lowercase()));
        Ok(out)
    }

    // ==================== QUẢN TRỊ NHÓM (`TalkService` — Pha 2 v3.2.0) ====================

    /// Tạo nhóm chat LINE mới (`TalkService::createChat`).
    pub async fn create_chat(
        &self,
        auth_token: &str,
        name: &str,
        target_mids: &[String],
    ) -> Result<LineConversation, String> {
        let clean = name.trim();
        if clean.is_empty() {
            return Err("Tên nhóm LINE không được để trống".into());
        }
        let mids: Vec<TVal> = target_mids
            .iter()
            .filter(|m| !m.trim().is_empty())
            .map(|m| TVal::Str(m.trim().to_string()))
            .collect();
        let mut args = BTreeMap::new();
        args.insert(
            1,
            TVal::struct_from([
                (1, TVal::I32((now_ms() & 0x7fff_ffff) as i32)),
                (2, TVal::I32(0)), // ChatType::GROUP
                (3, TVal::Str(clean.to_string())),
                (4, TVal::Set(CT_BINARY, mids)),
                (5, TVal::Str(String::new())),
            ]),
        );
        let r = self
            .thrift_call(PATH_TALK, "createChat", &args, Some(auth_token), None)
            .await?;
        let chat_mid = r
            .get(&0)
            .and_then(|resp| resp.field(1))
            .and_then(|ch| ch.field(2))
            .and_then(TVal::as_str)
            .unwrap_or("")
            .to_string();
        if chat_mid.is_empty() {
            return Err("Máy chủ LINE không trả về mã nhóm mới".into());
        }
        Ok(LineConversation {
            id: chat_mid,
            name: clean.to_string(),
            avatar: String::new(),
            is_group: true,
            last_text: "Đã tạo nhóm mới".into(),
            last_ts: now_ms(),
            unread: 0,
            member_count: (target_mids.len() + 1) as i64,
            ..Default::default()
        })
    }

    /// Mời thêm thành viên vào nhóm LINE (`TalkService::inviteIntoChat`).
    pub async fn invite_into_chat(
        &self,
        auth_token: &str,
        chat_mid: &str,
        target_mids: &[String],
    ) -> Result<(), String> {
        let mids: Vec<TVal> = target_mids
            .iter()
            .filter(|m| !m.trim().is_empty())
            .map(|m| TVal::Str(m.trim().to_string()))
            .collect();
        if mids.is_empty() {
            return Err("Hãy chọn ít nhất 1 bạn bè để mời vào nhóm".into());
        }
        let mut args = BTreeMap::new();
        args.insert(
            1,
            TVal::struct_from([
                (1, TVal::I32((now_ms() & 0x7fff_ffff) as i32)),
                (2, TVal::Str(chat_mid.to_string())),
                (3, TVal::Set(CT_BINARY, mids)),
            ]),
        );
        self.thrift_call(PATH_TALK, "inviteIntoChat", &args, Some(auth_token), None)
            .await?;
        Ok(())
    }

    /// Mời thành viên ra khỏi nhóm LINE (`TalkService::deleteOtherFromChat`).
    pub async fn delete_other_from_chat(
        &self,
        auth_token: &str,
        chat_mid: &str,
        target_mids: &[String],
    ) -> Result<(), String> {
        let mids: Vec<TVal> = target_mids
            .iter()
            .filter(|m| !m.trim().is_empty())
            .map(|m| TVal::Str(m.trim().to_string()))
            .collect();
        if mids.is_empty() {
            return Ok(());
        }
        let mut args = BTreeMap::new();
        args.insert(
            1,
            TVal::struct_from([
                (1, TVal::I32((now_ms() & 0x7fff_ffff) as i32)),
                (2, TVal::Str(chat_mid.to_string())),
                (3, TVal::Set(CT_BINARY, mids)),
            ]),
        );
        self.thrift_call(
            PATH_TALK,
            "deleteOtherFromChat",
            &args,
            Some(auth_token),
            None,
        )
        .await?;
        Ok(())
    }

    /// Đổi tên nhóm LINE (`TalkService::updateChat`, `updatedAttribute = 1 /* NAME */`).
    pub async fn update_chat_name(
        &self,
        auth_token: &str,
        chat_mid: &str,
        new_name: &str,
    ) -> Result<(), String> {
        let clean = new_name.trim();
        if clean.is_empty() {
            return Err("Tên nhóm mới không được để trống".into());
        }
        let chat_struct = TVal::struct_from([
            (1, TVal::I32(0)), // ChatType::GROUP
            (2, TVal::Str(chat_mid.to_string())),
            (6, TVal::Str(clean.to_string())),
        ]);
        let mut args = BTreeMap::new();
        args.insert(
            1,
            TVal::struct_from([
                (1, TVal::I32((now_ms() & 0x7fff_ffff) as i32)),
                (2, chat_struct),
                (3, TVal::I32(1)), // ChatAttribute::NAME
            ]),
        );
        self.thrift_call(PATH_TALK, "updateChat", &args, Some(auth_token), None)
            .await?;
        Ok(())
    }

    /// Rời khỏi nhóm LINE (`TalkService::deleteSelfFromChat`).
    pub async fn leave_chat(&self, auth_token: &str, chat_mid: &str) -> Result<(), String> {
        let mut args = BTreeMap::new();
        args.insert(
            1,
            TVal::struct_from([
                (1, TVal::I32((now_ms() & 0x7fff_ffff) as i32)),
                (2, TVal::Str(chat_mid.to_string())),
            ]),
        );
        self.thrift_call(
            PATH_TALK,
            "deleteSelfFromChat",
            &args,
            Some(auth_token),
            None,
        )
        .await?;
        Ok(())
    }

    // ==================== CUỘC GỌI NHÓM (`CallService` /V4 - Pha D) ====================

    /// Tạo đường dẫn phòng gọi nhóm LINE (`CallService::createGroupCallUrl` tại `/V4`).
    pub async fn create_group_call_url(
        &self,
        auth_token: &str,
        title: &str,
    ) -> Result<String, String> {
        let clean_title = if title.trim().is_empty() {
            "Phòng gọi DPChat"
        } else {
            title.trim()
        };
        let mut args = BTreeMap::new();
        args.insert(
            2,
            TVal::struct_from([(1, TVal::Str(clean_title.to_string()))]),
        );
        let r = self
            .thrift_call(
                PATH_CALL,
                "createGroupCallUrl",
                &args,
                Some(auth_token),
                None,
            )
            .await?;
        let Some(ok) = r.get(&0) else {
            return Err("LINE CallService không trả về đường dẫn phòng gọi".into());
        };
        // Tìm URL ở field 1 hoặc trong struct con (urlId / url)
        let url_str = ok
            .field(1)
            .and_then(TVal::as_str)
            .or_else(|| ok.field(2).and_then(TVal::as_str))
            .or_else(|| {
                ok.field(1)
                    .and_then(|s| s.field(1).or_else(|| s.field(2)))
                    .and_then(TVal::as_str)
            })
            .unwrap_or("")
            .trim();
        if url_str.is_empty() {
            return Err("Không đọc được URL phòng gọi từ phản hồi CallService".into());
        }
        if url_str.starts_with("http://") || url_str.starts_with("https://") {
            Ok(url_str.to_string())
        } else {
            Ok(format!("https://line.me/R/meeting/{url_str}"))
        }
    }
}

impl Default for LineDirectClient {
    fn default() -> Self {
        Self::new()
    }
}

struct RawTalkMessage {
    msg: LineMessage,
    from: String,
    to: String,
    to_type: i32,
    content_type: i32,
    spec_version: i32,
    chunks: Vec<Vec<u8>>,
    obs_oid: String,
    obs_sid: String,
    duration_ms: i64,
}

fn format_duration_ms(ms: i64) -> String {
    let total_sec = (ms / 1000).max(0);
    let m = total_sec / 60;
    let s = total_sec % 60;
    format!("{m:02}:{s:02}")
}

fn parse_talk_message(v: &TVal, my_mid: &str, fallback_chat_id: &str) -> LineMessage {
    parse_raw_talk_message(v, my_mid, fallback_chat_id).msg
}

fn parse_raw_talk_message(v: &TVal, my_mid: &str, fallback_chat_id: &str) -> RawTalkMessage {
    let from = v.field(1).and_then(TVal::as_str).unwrap_or("").to_string();
    let to = v.field(2).and_then(TVal::as_str).unwrap_or("").to_string();
    let to_type = v.field(3).and_then(TVal::as_i64).unwrap_or(0) as i32;
    let id = v
        .field(4)
        .and_then(TVal::as_str)
        .map(str::to_string)
        .unwrap_or_else(|| format!("msg_{}", now_ms()));
    let ts = v.field(5).and_then(TVal::as_i64).unwrap_or_else(now_ms);
    let mine = !my_mid.is_empty() && from == my_mid;
    let chat_id = if !fallback_chat_id.is_empty() {
        fallback_chat_id.to_string()
    } else if to.starts_with('c') || to.starts_with('r') || mine {
        to.clone()
    } else {
        from.clone()
    };
    let ctype = v.field(15).and_then(TVal::as_i64).unwrap_or(0) as i32;
    let raw_text = v.field(10).and_then(TVal::as_str).unwrap_or("").to_string();
    let chunks: Vec<Vec<u8>> = v
        .field(20)
        .and_then(TVal::as_list)
        .map(|list| {
            list.iter()
                .filter_map(|item| item.as_bytes().map(|b| b.to_vec()))
                .collect()
        })
        .unwrap_or_default();
    let has_e2ee_chunks = !chunks.is_empty();
    let mut file_name = String::new();
    let mut is_e2ee_meta = false;
    let mut spec_version = 2i32;
    let mut obs_oid = String::new();
    let mut obs_sid = String::new();
    let mut stkid = String::new();
    let mut duration_ms = 0i64;
    let mut voip_type = String::new();
    let mut voip_result = String::new();
    let mut voip_duration = 0i64;
    let mut meta_alt_text = String::new();
    let mut meta_display_name = String::new();
    let mut meta_album_name = String::new();
    let mut meta_service_name = String::new();
    let mut meta_loc_text = String::new();
    let mut meta_title = String::new();
    let mut meta_sub_text = String::new();
    let mut meta_url = String::new();
    if let Some(TVal::Map(_, _, entries)) = v.field(18) {
        for (k, val) in entries {
            let ks = k.as_str().unwrap_or("");
            let vs = val.as_str().unwrap_or("");
            match ks {
                "FILE_NAME" if !vs.is_empty() => file_name = vs.to_string(),
                "OID" if !vs.is_empty() => obs_oid = vs.to_string(),
                "SID" if !vs.is_empty() => obs_sid = vs.to_string(),
                "STKID" if !vs.is_empty() => stkid = vs.to_string(),
                "DURATION" if !vs.is_empty() => {
                    if let Ok(d) = vs.parse::<i64>() {
                        duration_ms = d;
                    }
                }
                "VOIP_TYPE" if !vs.is_empty() => voip_type = vs.to_string(),
                "VOIP_RESULT" if !vs.is_empty() => voip_result = vs.to_string(),
                "VOIP_DURATION" if !vs.is_empty() => {
                    if let Ok(d) = vs.parse::<i64>() {
                        voip_duration = d;
                    }
                }
                "ALT_TEXT" | "altText" | "text" if !vs.is_empty() && meta_alt_text.is_empty() => {
                    meta_alt_text = vs.to_string();
                }
                "displayName" if !vs.is_empty() => meta_display_name = vs.to_string(),
                "albumName" if !vs.is_empty() => meta_album_name = vs.to_string(),
                "serviceName" if !vs.is_empty() => meta_service_name = vs.to_string(),
                "locText" | "LOC_TEXT" | "locKey" | "LOC_KEY"
                    if !vs.is_empty() && meta_loc_text.is_empty() =>
                {
                    meta_loc_text = vs.to_string();
                }
                "title" | "TITLE" if !vs.is_empty() && meta_title.is_empty() => {
                    meta_title = vs.to_string();
                }
                "subText" | "SUB_TEXT" if !vs.is_empty() && meta_sub_text.is_empty() => {
                    meta_sub_text = vs.to_string();
                }
                "postEndUrl" | "DOWNLOAD_URL" | "PREVIEW_URL"
                    if !vs.is_empty() && meta_url.is_empty() =>
                {
                    meta_url = vs.to_string();
                }
                "e2eeVersion" if !vs.is_empty() => {
                    is_e2ee_meta = true;
                    if let Ok(sv) = vs.parse::<i32>() {
                        spec_version = sv;
                    }
                }
                _ => {}
            }
        }
    }
    let loc_title = v
        .field(11)
        .and_then(|l| l.field(1))
        .and_then(TVal::as_str)
        .unwrap_or("")
        .trim()
        .to_string();
    let loc_addr = v
        .field(11)
        .and_then(|l| l.field(2))
        .and_then(TVal::as_str)
        .unwrap_or("")
        .trim()
        .to_string();
    let reply_to_id = v
        .field(21)
        .and_then(TVal::as_str)
        .unwrap_or("")
        .to_string();
    let mut react_emojis: Vec<&'static str> = Vec::new();
    if let Some(rlist) = v.field(27).and_then(TVal::as_list) {
        for ritem in rlist {
            let code = ritem
                .field(3)
                .and_then(|rt| rt.field(1))
                .and_then(TVal::as_i64)
                .unwrap_or(0);
            if let Some(em) = reaction_code_to_emoji(code as i32) {
                if !react_emojis.contains(&em) {
                    react_emojis.push(em);
                }
            }
        }
    }
    let reactions = react_emojis.join(" ");
    let is_e2ee = has_e2ee_chunks || is_e2ee_meta;
    let safe_fname = if file_name.is_empty() {
        "file.bin".to_string()
    } else {
        file_name.replace('|', "_")
    };
    let media_url = match ctype {
        1 if !id.is_empty() => {
            if is_e2ee {
                format!("line-e2ee-obs://{id}")
            } else {
                format!("line-obs://{id}")
            }
        }
        2 if !id.is_empty() => {
            if is_e2ee {
                format!("line-e2ee-obs-vid://{id}")
            } else {
                format!("line-obs-vid://{id}")
            }
        }
        3 if !id.is_empty() => {
            if is_e2ee {
                format!("line-e2ee-obs-aud://{id}")
            } else {
                format!("line-obs-aud://{id}")
            }
        }
        7 if !stkid.is_empty() => format!("line-stk://{stkid}"),
        14 if !id.is_empty() => {
            if is_e2ee {
                format!("line-e2ee-obs-file://{id}|{safe_fname}")
            } else {
                format!("line-obs-file://{id}|{safe_fname}")
            }
        }
        _ => String::new(),
    };

    let (msg_type, text) = match ctype {
        1 => (
            "image".to_string(),
            if !raw_text.is_empty() {
                raw_text
            } else if is_e2ee {
                "[Hình ảnh (E2EE)]".into()
            } else {
                "[Hình ảnh]".into()
            },
        ),
        2 => (
            "video".to_string(),
            if duration_ms > 0 {
                format!("[Video {}]", format_duration_ms(duration_ms))
            } else {
                "[Video]".into()
            },
        ),
        3 => (
            "voice".to_string(),
            if duration_ms > 0 {
                format!("[Tin nhắn thoại {}]", format_duration_ms(duration_ms))
            } else {
                "[Tin nhắn thoại]".into()
            },
        ),
        6 => {
            let call_kind = if voip_type.eq_ignore_ascii_case("V") || voip_type.eq_ignore_ascii_case("VIDEO") {
                "📹 Cuộc gọi video"
            } else {
                "📞 Cuộc gọi thoại"
            };
            let status_txt = match voip_result.to_ascii_lowercase().as_str() {
                "canceled" | "cancel" => "Đã huỷ".to_string(),
                "rejected" | "reject" | "busy" => "Bị từ chối / bận".to_string(),
                "noanswer" | "missed" => "Cuộc gọi nhỡ".to_string(),
                _ if voip_duration > 0 => format!("Thời lượng {}", format_duration_ms(voip_duration)),
                _ => "Thông báo cuộc gọi".to_string(),
            };
            ("call".to_string(), format!("{call_kind} — {status_txt}"))
        }
        7 => ("sticker".to_string(), "[Sticker]".into()),
        13 => (
            "text".to_string(),
            if !meta_display_name.is_empty() {
                format!("👤 Danh thiếp: {meta_display_name}")
            } else {
                "👤 [Danh thiếp LINE]".into()
            },
        ),
        14 => (
            "file".to_string(),
            if file_name.is_empty() {
                "[Tệp đính kèm]".into()
            } else {
                format!("[Tệp] {file_name}")
            },
        ),
        15 => {
            let body = if !loc_title.is_empty() && !loc_addr.is_empty() {
                format!("📍 {loc_title} — {loc_addr}")
            } else if !loc_addr.is_empty() {
                format!("📍 {loc_addr}")
            } else if !loc_title.is_empty() {
                format!("📍 {loc_title}")
            } else if !raw_text.is_empty() {
                format!("📍 {raw_text}")
            } else {
                "📍 [Vị trí được chia sẻ]".into()
            };
            ("text".to_string(), body)
        }
        16 => {
            let body = if !meta_album_name.is_empty() {
                format!("🖼 Album ảnh: {meta_album_name}")
            } else if !meta_alt_text.is_empty() {
                format!("📌 {meta_alt_text}")
            } else if !meta_loc_text.is_empty() {
                format!("📌 {meta_loc_text}")
            } else if !meta_title.is_empty() {
                format!("📌 {meta_title}")
            } else if !raw_text.is_empty() {
                raw_text
            } else if !meta_service_name.is_empty() {
                format!("📌 Thông báo {meta_service_name}")
            } else {
                "📌 [Thông báo Album / Ghi chú]".into()
            };
            ("text".to_string(), body)
        }
        18 => {
            let body = if !meta_title.is_empty() {
                if !meta_sub_text.is_empty() {
                    format!("🎵 {meta_title} — {meta_sub_text}")
                } else {
                    format!("🎵 {meta_title}")
                }
            } else if !raw_text.is_empty() {
                raw_text
            } else {
                "🎵 [Âm nhạc]".into()
            };
            ("text".to_string(), body)
        }
        12 | 22 => {
            let body = if !meta_alt_text.is_empty() {
                meta_alt_text
            } else if !meta_title.is_empty() {
                meta_title
            } else if !raw_text.is_empty() {
                raw_text
            } else if !meta_url.is_empty() {
                meta_url
            } else {
                "[Thẻ nội dung LINE]".into()
            };
            ("text".to_string(), body)
        }
        _ => (
            "text".to_string(),
            if !raw_text.is_empty() {
                raw_text
            } else if is_e2ee {
                "[Tin nhắn mã hoá đầu cuối E2EE]".into()
            } else if !meta_alt_text.is_empty() {
                meta_alt_text
            } else if !meta_title.is_empty() {
                meta_title
            } else if !meta_loc_text.is_empty() {
                meta_loc_text
            } else if !meta_url.is_empty() {
                meta_url
            } else if ctype != 0 {
                format!("[Tin nhắn LINE loại #{ctype}]")
            } else {
                String::new()
            },
        ),
    };

    let msg = LineMessage {
        id,
        chat_id,
        sender_id: from.clone(),
        sender_name: String::new(),
        mine,
        msg_type,
        text,
        media_url,
        ts,
        reply_to_id,
        reactions,
        unsent: false,
        ..Default::default()
    };

    RawTalkMessage {
        msg,
        from,
        to,
        to_type,
        content_type: ctype,
        spec_version,
        chunks,
        obs_oid,
        obs_sid,
        duration_ms,
    }
}

/// Trích xuất và giải mã bộ khoá E2EE từ phản hồi `qrCodeLoginV2` / `qrCodeLoginV2ForSecure`.
/// Hỗ trợ cả 3 vị trí LINE có thể trả về: `field 10` (Map), `field 6` (metaData Map trực tiếp),
/// hoặc chuỗi JSON nằm trong `field 6["e2eeInfo"]`.
fn read_e2ee_map(val: &TVal, pub_b64: &mut String, enc_kc_b64: &mut String) {
    if let TVal::Map(_, _, entries) = val {
        for (k, v) in entries {
            let ks = k.as_str().unwrap_or("");
            let vs = v.as_str().unwrap_or("");
            if ks == "publicKey" && !vs.is_empty() {
                *pub_b64 = vs.to_string();
            } else if ks == "encryptedKeyChain" && !vs.is_empty() {
                *enc_kc_b64 = vs.to_string();
            } else if ks == "e2eeInfo" && !vs.is_empty() {
                if let Ok(j) = serde_json::from_str::<serde_json::Value>(vs) {
                    if let Some(p) = j.get("publicKey").and_then(|x| x.as_str()) {
                        *pub_b64 = p.to_string();
                    }
                    if let Some(e) = j.get("encryptedKeyChain").and_then(|x| x.as_str()) {
                        *enc_kc_b64 = e.to_string();
                    }
                }
            }
        }
    }
}

fn extract_e2ee_keys_from_login_reply(ok_val: &TVal, qr_priv_key: &[u8; 32]) -> Vec<E2eeKeyPair> {
    let mut pub_b64 = String::new();
    let mut enc_kc_b64 = String::new();

    if let Some(f10) = ok_val.field(10) {
        read_e2ee_map(f10, &mut pub_b64, &mut enc_kc_b64);
    }
    if pub_b64.is_empty() || enc_kc_b64.is_empty() {
        if let Some(f6) = ok_val.field(6) {
            read_e2ee_map(f6, &mut pub_b64, &mut enc_kc_b64);
        }
    }
    if pub_b64.is_empty() || enc_kc_b64.is_empty() {
        return Vec::new();
    }
    e2ee::decode_e2ee_keychain(&pub_b64, qr_priv_key, &enc_kc_b64).unwrap_or_default()
}

fn json_id_str(v: Option<&serde_json::Value>) -> String {
    match v {
        Some(serde_json::Value::String(s)) => s.clone(),
        Some(serde_json::Value::Number(n)) => n.to_string(),
        _ => String::new(),
    }
}

/// Lưu bytes ảnh bất kỳ (JPEG/PNG/WebP) ra tệp `.jpg` chuẩn chất lượng 92%.
pub fn save_image_bytes_as_jpg(bytes: &[u8], dest: &Path) -> Result<(), String> {
    if let Some(parent) = dest.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|e| format!("Không tạo được thư mục lưu ảnh: {e}"))?;
    }
    // Nếu dữ liệu gốc đã là JPEG chuẩn (SOI FF D8 FF) thì ghi thẳng không suy hao chất lượng
    if bytes.len() >= 3 && bytes[0] == 0xFF && bytes[1] == 0xD8 && bytes[2] == 0xFF {
        return std::fs::write(dest, bytes)
            .map_err(|e| format!("Không lưu được ảnh JPG: {e}"));
    }
    let dyn_img = image::load_from_memory(bytes)
        .map_err(|e| format!("Không giải mã được ảnh để lưu JPG: {e}"))?;
    let rgb = dyn_img.to_rgb8();
    let mut out = Vec::new();
    let mut enc = image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, 92);
    enc.encode_image(&rgb)
        .map_err(|e| format!("Lỗi nén ảnh sang JPG: {e}"))?;
    std::fs::write(dest, out).map_err(|e| format!("Không ghi được tệp JPG: {e}"))
}

fn build_get_message_boxes_args(limit: i32, last_msgs: i32) -> BTreeMap<i16, TVal> {
    let mut args = BTreeMap::new();
    args.insert(
        2,
        TVal::struct_from([
            // activeOnly = false để máy chủ LINE trả đủ cả các cuộc trò chuyện cũ hơn 14 ngày
            (3, TVal::Bool(false)),
            (4, TVal::I32(limit)),
            (5, TVal::Bool(true)),
            (6, TVal::I32(last_msgs)),
        ]),
    );
    args.insert(3, TVal::I32(0));
    args
}

fn build_get_recent_messages_args(chat_id: &str, limit: usize) -> BTreeMap<i16, TVal> {
    let mut args = BTreeMap::new();
    args.insert(2, TVal::Str(chat_id.to_string()));
    args.insert(3, TVal::I32(limit.clamp(10, 100) as i32));
    args
}

fn format_line_avatar(picture_path: &str) -> String {
    if picture_path.is_empty() {
        return String::new();
    }
    if picture_path.starts_with("http") {
        return picture_path.to_string();
    }
    let slash = if picture_path.starts_with('/') { "" } else { "/" };
    format!("https://obs.line-scdn.net{slash}{picture_path}/preview")
}

fn render_qr_png_b64(url: &str) -> Result<String, String> {
    let qr = QrCode::encode_text(url, QrCodeEcc::Medium)
        .map_err(|e| format!("Lỗi tạo mã QR LINE: {e}"))?;
    let size = qr.size() as u32;
    let border = 3u32;
    let scale = 6u32;
    let dim = (size + border * 2) * scale;
    let mut img = image::RgbaImage::from_pixel(dim, dim, image::Rgba([255, 255, 255, 255]));
    for y in 0..size {
        for x in 0..size {
            if qr.get_module(x as i32, y as i32) {
                let px0 = (x + border) * scale;
                let py0 = (y + border) * scale;
                for dy in 0..scale {
                    for dx in 0..scale {
                        img.put_pixel(px0 + dx, py0 + dy, image::Rgba([15, 23, 42, 255]));
                    }
                }
            }
        }
    }
    let mut buf = Cursor::new(Vec::new());
    image::DynamicImage::ImageRgba8(img)
        .write_to(&mut buf, image::ImageFormat::Png)
        .map_err(|e| format!("Lỗi xuất ảnh QR PNG: {e}"))?;
    Ok(base64::engine::general_purpose::STANDARD.encode(buf.into_inner()))
}

fn url_encode_component(s: &str) -> String {
    let mut out = String::with_capacity(s.len() * 2);
    for b in s.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(b as char);
            }
            _ => {
                out.push_str(&format!("%{:02X}", b));
            }
        }
    }
    out
}

fn build_verify_certificate_args(auth_session_id: &str, certificate: &str) -> BTreeMap<i16, TVal> {
    let mut fields = vec![(1, TVal::Str(auth_session_id.to_string()))];
    let cert = certificate.trim();
    if !cert.is_empty() {
        fields.push((2, TVal::Str(cert.to_string())));
    }
    let mut args = BTreeMap::new();
    args.insert(1, TVal::struct_from(fields));
    args
}

fn is_retryable_long_poll_err(err: &str) -> bool {
    let lower = err.to_ascii_lowercase();
    lower.contains("timed out")
        || lower.contains("timeout")
        || lower.contains("http 408")
        || lower.contains("http 410")
        || lower.contains("phản hồi rỗng")
}

#[cfg(test)]
fn generate_x25519_public_key() -> [u8; 32] {
    e2ee::generate_x25519_keypair().1
}

pub fn reaction_code_to_emoji(code: i32) -> Option<&'static str> {
    match code {
        2 => Some("👍"),
        3 => Some("❤️"),
        4 => Some("😂"),
        5 => Some("😮"),
        6 => Some("😢"),
        7 => Some("😡"),
        _ => None,
    }
}

fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn verify_certificate_args_omits_empty_cert_and_keeps_present_cert() {
        let empty_args = build_verify_certificate_args("SQ_TEST_1", "   ");
        let req = empty_args.get(&1).expect("struct arg 1");
        assert_eq!(req.field(1).and_then(TVal::as_str), Some("SQ_TEST_1"));
        assert!(req.field(2).is_none());

        let with_cert = build_verify_certificate_args("SQ_TEST_1", "CERT_ABC");
        let req2 = with_cert.get(&1).expect("struct arg 1");
        assert_eq!(req2.field(1).and_then(TVal::as_str), Some("SQ_TEST_1"));
        assert_eq!(req2.field(2).and_then(TVal::as_str), Some("CERT_ABC"));
    }

    #[test]
    fn retryable_long_poll_errors_cover_408_410_timeout_and_empty() {
        assert!(is_retryable_long_poll_err("LINE trả HTTP 410 Gone khi gọi checkQrCodeVerified"));
        assert!(is_retryable_long_poll_err("LINE trả HTTP 408 Request Timeout"));
        assert!(is_retryable_long_poll_err("operation timed out"));
        assert!(is_retryable_long_poll_err("LINE long-poll phản hồi rỗng (checkQrCodeVerified, HTTP 204)"));
        assert!(!is_retryable_long_poll_err("LINE createPinCode lỗi (code=100): hết hạn"));
    }

    #[test]
    fn x25519_public_key_is_nonzero_32_bytes() {
        let k1 = generate_x25519_public_key();
        let k2 = generate_x25519_public_key();
        assert_ne!(k1, [0u8; 32]);
        assert_ne!(k1, k2);
    }

    #[test]
    fn message_boxes_and_recent_messages_args_use_correct_field_ids() {
        let mb = build_get_message_boxes_args(50, 1);
        assert!(mb.get(&1).is_none());
        let req = mb.get(&2).expect("field 2 MessageBoxListRequest");
        assert_eq!(req.field(3).and_then(TVal::as_bool), Some(false));
        assert_eq!(req.field(4).and_then(TVal::as_i64), Some(50));
        assert_eq!(req.field(5).and_then(TVal::as_bool), Some(true));
        assert_eq!(req.field(6).and_then(TVal::as_i64), Some(1));
        assert_eq!(mb.get(&3).and_then(TVal::as_i64), Some(0));

        let rm = build_get_recent_messages_args("c123", 40);
        assert_eq!(rm.get(&2).and_then(TVal::as_str), Some("c123"));
        assert_eq!(rm.get(&3).and_then(TVal::as_i64), Some(40));
    }

    #[test]
    fn save_png_bytes_converts_cleanly_to_valid_jpg() {
        let img = image::RgbaImage::from_pixel(4, 4, image::Rgba([6, 199, 85, 255]));
        let mut png_buf = Cursor::new(Vec::new());
        image::DynamicImage::ImageRgba8(img)
            .write_to(&mut png_buf, image::ImageFormat::Png)
            .unwrap();
        let dest = std::env::temp_dir().join(format!("dpchat_line_jpg_{}.jpg", std::process::id()));
        save_image_bytes_as_jpg(&png_buf.into_inner(), &dest).expect("save jpg");
        let saved = std::fs::read(&dest).unwrap();
        assert!(saved.len() > 20);
        assert_eq!(&saved[..3], &[0xFF, 0xD8, 0xFF]);
        let _ = std::fs::remove_file(&dest);
    }

    #[test]
    fn album_api_json_validation_and_id_extraction() {
        assert_eq!(PATH_ALBUM_CREATE, "/ext/album/api/v6/albums/create");
        assert_eq!(PATH_ALBUM_LIST_ROOM, "/ext/album/api/v6/albums");

        let err_404 = serde_json::json!({
            "code": 404,
            "message": "Request method 'POST' is not supported",
            "result": null
        });
        assert!(check_album_json_ok(&err_404, "LINE tạo Album lỗi").is_err());

        let nested_404 = serde_json::json!({
            "code": 0,
            "message": "success",
            "result": { "status": 404, "error": "Not Found" }
        });
        assert!(check_album_json_ok(&nested_404, "LINE tạo Album lỗi").is_err());

        let ok_flat = serde_json::json!({
            "code": 0,
            "message": "success",
            "result": { "albumId": 5353839239560443201_i64 }
        });
        assert!(check_album_json_ok(&ok_flat, "LINE tạo Album lỗi").is_ok());
        assert_eq!(extract_created_album_id(&ok_flat), "5353839239560443201");

        let ok_nested = serde_json::json!({
            "code": 0,
            "result": { "album": { "id": "998877" } }
        });
        assert_eq!(extract_created_album_id(&ok_nested), "998877");
    }

    #[test]
    #[ignore = "kiểm thử kết nối thật tới https://legy.line-apps.com"]
    fn live_direct_qr_session_from_windows() {
        let rt = tokio::runtime::Runtime::new().unwrap();
        let qr = rt
            .block_on(LineDirectClient::new().start_qr_session())
            .expect("tạo phiên QR LINE trực tiếp thất bại");
        println!(
            "DIRECT QR URL LEN: {}, max_count={}, interval_sec={}, nonce_len={}",
            qr.qr_url.len(),
            qr.max_count,
            qr.interval_sec,
            qr.nonce.len()
        );
        assert!(qr.qr_url.starts_with("https://line.me/"));
        assert!(qr.qr_png_b64.len() > 200);
        assert!(qr.max_count >= 1);
        assert!(qr.interval_sec >= 10);
    }
}
