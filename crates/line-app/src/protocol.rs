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
use ring::agreement::{self, EphemeralPrivateKey, X25519};
use ring::rand::{SecureRandom, SystemRandom};
use serde::{Deserialize, Serialize};

use crate::db::{LineConversation, LineMessage, LineProfile};
use crate::thrift::{self, TVal, CT_BINARY};

pub const LINE_HOST: &str = "https://legy.line-apps.com";
const LINE_OBS_HOST: &str = "https://obs.line-apps.com";
const LINE_APP_HEADER: &str = "DESKTOPWIN\t9.7.0.3556\tWINDOWS\t10.0.0-NT-x64";
const LINE_USER_AGENT: &str = "Line/9.7.0.3556";
const PATH_SQR: &str = "/acct/lgn/sq/v1";
const PATH_SQR_LP: &str = "/acct/lp/lgn/sq/v1";
const PATH_TALK: &str = "/S4";
const PATH_SYNC: &str = "/SYNC4";
const PATH_CHANNEL: &str = "/CH4";
const PATH_TOKEN_REFRESH: &str = "/EXT/auth/tokenrefresh/v1";
const MOA_CHANNEL_ID: &str = "1375220249";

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
}

/// Kết quả từng bước trong luồng chờ quét QR LINE.
#[derive(Clone, Debug)]
pub enum DirectQrStep {
    PinRequired(String),
    LoggedIn(LineSession),
    Error(String),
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
            .header("user-agent", LINE_USER_AGENT)
            .header("x-line-application", LINE_APP_HEADER)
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

        // Gắn khoá công khai X25519 thật (32 bytes) theo chuẩn QR LINE hiện đại.
        let pub_key = generate_x25519_public_key();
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

    /// Yêu cầu LINE sinh mã PIN 6 số để hiển thị trên màn hình DPZalo.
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

    /// Hoàn tất đăng nhập QR và nhận `authToken` + `certificate` trực tiếp từ máy chủ LINE.
    pub async fn finish_qr_login(&self, qr: &DirectQrSession) -> Result<LineSession, String> {
        let mut req_fields = vec![
            (1, TVal::Str(qr.auth_session_id.clone())),
            (2, TVal::Str("DPZalo Windows".into())),
            (3, TVal::Str("DPZalo-PC".into())),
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
            Err(_) if method == "qrCodeLoginV2ForSecure" => {
                // Fallback về qrCodeLoginV2 tiêu chuẩn (bỏ field 5 nonce)
                let mut fb_args = BTreeMap::new();
                fb_args.insert(
                    1,
                    TVal::struct_from([
                        (1, TVal::Str(qr.auth_session_id.clone())),
                        (2, TVal::Str("DPZalo Windows".into())),
                        (3, TVal::Str("DPZalo-PC".into())),
                        (4, TVal::Bool(true)),
                    ]),
                );
                self.thrift_call(PATH_SQR, "qrCodeLoginV2", &fb_args, None, None)
                    .await?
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
        Ok(sess)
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
    ) -> Result<Vec<LineConversation>, String> {
        let args = build_get_message_boxes_args(80, 1);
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
            let last_msg = b
                .field(7)
                .and_then(TVal::as_list)
                .and_then(|l| l.first())
                .map(|m| parse_talk_message(m, my_mid, &id));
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
                            });
                        }
                    }
                }
            }
        }

        // Bổ sung tên hiển thị cho liên hệ 1-1 (`getContacts`)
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
                        if let Some(item) = parsed.iter_mut().find(|x| x.id == mid) {
                            if !name.is_empty() {
                                item.name = name.to_string();
                            }
                            item.avatar = format_line_avatar(pic);
                        }
                    }
                }
            }
        }

        // Bổ sung tên hiển thị cho nhóm (`getChats`)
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
                    (2, TVal::Bool(false)),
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
                        if let Some(item) = parsed.iter_mut().find(|x| x.id == mid) {
                            if !name.is_empty() {
                                item.name = name.to_string();
                            }
                            item.avatar = format_line_avatar(pic);
                        }
                    }
                }
            }
        }

        parsed.sort_by(|a, b| b.last_ts.cmp(&a.last_ts));
        Ok(parsed)
    }

    /// Tải lịch sử tin nhắn gần nhất của 1 hội thoại (`getRecentMessagesV2`, 1 RPC duy nhất).
    pub async fn fetch_messages(
        &self,
        auth_token: &str,
        my_mid: &str,
        chat_id: &str,
        limit: usize,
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
        let mut out: Vec<LineMessage> = list
            .iter()
            .map(|m| parse_talk_message(m, my_mid, chat_id))
            .collect();
        out.sort_by_key(|m| m.ts);
        Ok(out)
    }

    /// Gửi tin nhắn chữ trực tiếp qua `TalkService::sendMessage`.
    pub async fn send_text(
        &self,
        auth_token: &str,
        my_mid: &str,
        chat_id: &str,
        text: &str,
    ) -> Result<LineMessage, String> {
        let mut args = BTreeMap::new();
        args.insert(1, TVal::I32(0)); // seq
        args.insert(
            2,
            TVal::struct_from([
                (2, TVal::Str(chat_id.to_string())),
                (10, TVal::Str(text.to_string())),
                (15, TVal::I32(0)), // ContentType::NONE
            ]),
        );
        let r = self
            .thrift_call(PATH_TALK, "sendMessage", &args, Some(auth_token), None)
            .await?;
        if let Some(m) = r.get(&0) {
            let mut parsed = parse_talk_message(m, my_mid, chat_id);
            parsed.mine = true;
            if parsed.text.is_empty() {
                parsed.text = text.to_string();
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
        })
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
        let resp = self
            .http
            .get(&url)
            .header("accept", "*/*")
            .header("user-agent", LINE_USER_AGENT)
            .header("x-line-application", LINE_APP_HEADER)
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

    /// Tải ảnh lên LINE OBS và gửi thẳng vào phòng chat (`uploadObjTalk`).
    pub async fn upload_and_send_image(
        &self,
        auth_token: &str,
        my_mid: &str,
        chat_id: &str,
        img_bytes: &[u8],
        filename: &str,
    ) -> Result<LineMessage, String> {
        if img_bytes.is_empty() {
            return Err("Tệp ảnh rỗng".into());
        }
        let reqseq = (now_ms() & 0x7fff_ffff) as i64;
        let params_json = serde_json::json!({
            "ver": "2.0",
            "name": if filename.trim().is_empty() { "dpzalo.jpg" } else { filename },
            "type": "image",
            "cat": "original",
            "oid": "reqseq",
            "tomid": chat_id,
            "reqseq": reqseq.to_string(),
        });
        let obs_params =
            base64::engine::general_purpose::STANDARD.encode(params_json.to_string().as_bytes());
        let url = format!("{LINE_OBS_HOST}/r/talk/m/reqseq");
        let resp = self
            .http
            .post(&url)
            .header("content-type", "application/octet-stream")
            .header("accept", "*/*")
            .header("user-agent", LINE_USER_AGENT)
            .header("x-line-application", LINE_APP_HEADER)
            .header("x-lal", "vi_VN")
            .header("x-lpv", "1")
            .header("x-lhm", "POST")
            .header("x-line-access", auth_token)
            .header("x-obs-params", obs_params)
            .body(img_bytes.to_vec())
            .send()
            .await
            .map_err(|e| format!("Lỗi gửi ảnh lên LINE OBS: {e}"))?;
        if !resp.status().is_success() {
            return Err(format!("LINE OBS từ chối tải ảnh lên (HTTP {})", resp.status()));
        }
        let oid = resp
            .headers()
            .get("x-obs-oid")
            .and_then(|v| v.to_str().ok())
            .unwrap_or("")
            .to_string();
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
        })
    }

    /// Đồng bộ sự kiện mới nhất trực tiếp từ `SyncService::sync` (`/SYNC4`).
    pub async fn fetch_operations(
        &self,
        auth_token: &str,
        my_mid: &str,
        local_rev: i64,
    ) -> Result<(i64, Vec<LineMessage>), String> {
        let mut args = BTreeMap::new();
        args.insert(
            1,
            TVal::struct_from([(1, TVal::I64(local_rev)), (2, TVal::I32(50))]),
        );
        let r = self
            .thrift_call(PATH_SYNC, "sync", &args, Some(auth_token), Some(15_000))
            .await?;
        let Some(ok) = r.get(&0) else {
            return Ok((local_rev, Vec::new()));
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
                        msgs.push(parse_talk_message(m, my_mid, ""));
                    }
                }
            }
        }
        Ok((max_rev, msgs))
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

    /// Lấy danh sách Album ảnh LINE (`POST /ext/album/moa/v2/albums`), có thể lọc theo `chat_id`.
    pub async fn fetch_albums(
        &self,
        auth_token: &str,
        my_mid: &str,
        chat_id_filter: Option<&str>,
    ) -> Result<Vec<LineAlbum>, String> {
        let ch_tok = self.get_album_channel_token(auth_token).await?;
        let url = format!("{LINE_HOST}/ext/album/moa/v2/albums?cursor=&orderBy=createTimeDesc&include=");
        let resp = self
            .http
            .post(&url)
            .header("accept", "application/json")
            .header("content-type", "application/json; charset=UTF-8")
            .header("user-agent", LINE_USER_AGENT)
            .header("x-line-application", LINE_APP_HEADER)
            .header("x-lal", "vi_VN")
            .header("x-lpv", "1")
            .header("x-lhm", "GET")
            .header("x-line-access", auth_token)
            .header("x-line-channeltoken", ch_tok)
            .header("x-line-mid", my_mid)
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
        let code = val.get("code").and_then(|v| v.as_i64()).unwrap_or(0);
        if code != 0 {
            let msg = val
                .get("message")
                .and_then(|v| v.as_str())
                .unwrap_or("Không thể truy cập Album");
            return Err(format!("LINE Album lỗi (code={code}): {msg}"));
        }
        let items = val
            .get("result")
            .and_then(|r| r.get("albums"))
            .and_then(|a| a.as_array())
            .cloned()
            .unwrap_or_default();
        let mut out = Vec::new();
        for a in items {
            let album_id = json_id_str(a.get("albumId"));
            let chat_id = a
                .get("chatId")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();
            if album_id.is_empty() {
                continue;
            }
            if let Some(filter) = chat_id_filter {
                if !filter.is_empty() && chat_id != filter {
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
            .header("user-agent", LINE_USER_AGENT)
            .header("x-line-application", LINE_APP_HEADER)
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
        let resp = self
            .http
            .post(&url)
            .header("accept", "*/*")
            .header("user-agent", LINE_USER_AGENT)
            .header("x-line-application", LINE_APP_HEADER)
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
}

impl Default for LineDirectClient {
    fn default() -> Self {
        Self::new()
    }
}

fn parse_talk_message(v: &TVal, my_mid: &str, fallback_chat_id: &str) -> LineMessage {
    let from = v.field(1).and_then(TVal::as_str).unwrap_or("").to_string();
    let to = v.field(2).and_then(TVal::as_str).unwrap_or("").to_string();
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
    let ctype = v.field(15).and_then(TVal::as_i64).unwrap_or(0);
    let raw_text = v.field(10).and_then(TVal::as_str).unwrap_or("").to_string();
    let has_e2ee_chunks = v.field(20).and_then(TVal::as_list).is_some_and(|l| !l.is_empty());
    let mut file_name = String::new();
    let mut is_e2ee_meta = false;
    if let Some(TVal::Map(_, _, entries)) = v.field(18) {
        for (k, val) in entries {
            let ks = k.as_str().unwrap_or("");
            let vs = val.as_str().unwrap_or("");
            if ks == "FILE_NAME" && !vs.is_empty() {
                file_name = vs.to_string();
            } else if ks == "e2eeVersion" && !vs.is_empty() {
                is_e2ee_meta = true;
            }
        }
    }
    let is_e2ee = has_e2ee_chunks || is_e2ee_meta;
    let media_url = if ctype == 1 && !id.is_empty() {
        if is_e2ee {
            format!("line-e2ee-obs://{id}")
        } else {
            format!("line-obs://{id}")
        }
    } else {
        String::new()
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
        2 => ("video".to_string(), "[Video]".into()),
        3 => ("voice".to_string(), "[Tin nhắn thoại]".into()),
        7 => ("sticker".to_string(), "[Sticker]".into()),
        14 => (
            "file".to_string(),
            if file_name.is_empty() {
                "[Tệp đính kèm]".into()
            } else {
                format!("[Tệp] {file_name}")
            },
        ),
        _ => (
            "text".to_string(),
            if !raw_text.is_empty() {
                raw_text
            } else if is_e2ee {
                "[Tin nhắn mã hoá đầu cuối E2EE]".into()
            } else {
                String::new()
            },
        ),
    };

    LineMessage {
        id,
        chat_id,
        sender_id: from,
        sender_name: String::new(),
        mine,
        msg_type,
        text,
        media_url,
        ts,
    }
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
            (3, TVal::Bool(true)),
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

fn generate_x25519_public_key() -> [u8; 32] {
    let rng = SystemRandom::new();
    if let Ok(priv_key) = EphemeralPrivateKey::generate(&X25519, &rng) {
        if let Ok(pub_key) = priv_key.compute_public_key() {
            let bytes = pub_key.as_ref();
            if bytes.len() == 32 {
                let mut out = [0u8; 32];
                out.copy_from_slice(bytes);
                return out;
            }
        }
    }
    let _ = agreement::X25519;
    let mut fallback = [0u8; 32];
    let _ = rng.fill(&mut fallback);
    fallback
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
        assert_eq!(req.field(3).and_then(TVal::as_bool), Some(true));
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
        let dest = std::env::temp_dir().join(format!("dpzalo_line_jpg_{}.jpg", std::process::id()));
        save_image_bytes_as_jpg(&png_buf.into_inner(), &dest).expect("save jpg");
        let saved = std::fs::read(&dest).unwrap();
        assert!(saved.len() > 20);
        assert_eq!(&saved[..3], &[0xFF, 0xD8, 0xFF]);
        let _ = std::fs::remove_file(&dest);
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
