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
const LINE_APP_HEADER: &str = "DESKTOPWIN\t9.7.0.3556\tWINDOWS\t10.0.0-NT-x64";
const LINE_USER_AGENT: &str = "Line/9.7.0.3556";
const PATH_SQR: &str = "/acct/lgn/sq/v1";
const PATH_SQR_LP: &str = "/acct/lp/lgn/sq/v1";
const PATH_TALK: &str = "/S4";
const PATH_POLL: &str = "/P4";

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

    /// Tải danh sách hộp tin nhắn (1-1 & nhóm) trực tiếp từ `TalkService::getMessageBoxes`.
    pub async fn fetch_conversations(
        &self,
        auth_token: &str,
        my_mid: &str,
    ) -> Result<Vec<LineConversation>, String> {
        let mut args = BTreeMap::new();
        args.insert(
            1,
            TVal::struct_from([(2, TVal::I32(50)), (3, TVal::I32(1))]),
        );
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
            let is_group = id.starts_with('c') || id.starts_with('r');
            if is_group {
                group_mids.push(id.clone());
            } else {
                user_mids.push(id.clone());
            }
            let unread = b.field(5).and_then(TVal::as_i64).unwrap_or(0);
            let last_ts_box = b.field(6).and_then(TVal::as_i64).unwrap_or(0);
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
                        let name = c.field(22).and_then(TVal::as_str).unwrap_or("");
                        let pic = c.field(24).and_then(TVal::as_str).unwrap_or("");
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

    /// Tải lịch sử tin nhắn của 1 hội thoại (`getPreviousMessagesV2WithRequest`).
    pub async fn fetch_messages(
        &self,
        auth_token: &str,
        my_mid: &str,
        chat_id: &str,
        limit: usize,
    ) -> Result<Vec<LineMessage>, String> {
        let mut box_args = BTreeMap::new();
        box_args.insert(
            1,
            TVal::struct_from([(2, TVal::I32(80)), (3, TVal::I32(1))]),
        );
        let r_box = self
            .thrift_call(PATH_TALK, "getMessageBoxes", &box_args, Some(auth_token), None)
            .await?;
        let boxes = r_box
            .get(&0)
            .and_then(|v| v.field(1))
            .and_then(TVal::as_list)
            .unwrap_or(&[]);
        let Some(target_box) = boxes
            .iter()
            .find(|b| b.field(1).and_then(TVal::as_str) == Some(chat_id))
        else {
            return Ok(Vec::new());
        };
        let Some(last_deliv) = target_box.field(3).cloned() else {
            return Ok(Vec::new());
        };

        let mut args = BTreeMap::new();
        args.insert(
            1,
            TVal::struct_from([
                (1, TVal::Str(chat_id.to_string())),
                (2, last_deliv),
                (3, TVal::I32(limit.clamp(10, 100) as i32)),
            ]),
        );
        let r = self
            .thrift_call(
                PATH_TALK,
                "getPreviousMessagesV2WithRequest",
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

    /// Long-poll sự kiện tin nhắn mới trực tiếp từ `TalkService::fetchOperations` (`/P4`).
    pub async fn fetch_operations(
        &self,
        auth_token: &str,
        my_mid: &str,
        local_rev: i64,
    ) -> Result<(i64, Vec<LineMessage>), String> {
        let mut args = BTreeMap::new();
        args.insert(2, TVal::I64(local_rev));
        args.insert(3, TVal::I32(50));
        let r = self
            .thrift_call(
                PATH_POLL,
                "fetchOperations",
                &args,
                Some(auth_token),
                Some(20_000),
            )
            .await?;
        let ops = r.get(&0).and_then(TVal::as_list).unwrap_or(&[]);
        let mut max_rev = local_rev;
        let mut msgs = Vec::new();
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
        Ok((max_rev, msgs))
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

    let (msg_type, text) = match ctype {
        1 => (
            "image".to_string(),
            if raw_text.is_empty() { "[Hình ảnh]".into() } else { raw_text },
        ),
        2 => ("video".to_string(), "[Video]".into()),
        3 => ("voice".to_string(), "[Tin nhắn thoại]".into()),
        7 => ("sticker".to_string(), "[Sticker]".into()),
        14 => ("file".to_string(), "[Tệp đính kèm]".into()),
        _ => (
            "text".to_string(),
            if !raw_text.is_empty() {
                raw_text
            } else if has_e2ee_chunks {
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
        media_url: String::new(),
        ts,
    }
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
