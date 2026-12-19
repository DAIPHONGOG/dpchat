//! DPChat Telegram MTProto 2.0 Engine (thuần Rust dùng `grammers 0.12`).
//!
//! Tính năng Pha 1:
//! - Lưu phiên Portable thuần Rust (`data/platforms/telegram/mtproto-session.json` + `telegram.db`).
//! - Đăng nhập **QR Code (`tg://login?token=...`)** tự xoay + xử lý chuyển DC (`MigrateTo`) + 2FA đám mây (SRP).
//! - Đăng nhập **Số điện thoại + Mã OTP** + 2FA đám mây (SRP).
//! - Đồng bộ **Thư mục chat (`messages.getDialogFilters`)**, **Danh sách hội thoại**, **Lịch sử tin nhắn**, **Gửi tin nhắn** và **Đồng bộ ngầm khi mở DPChat**.

pub mod accounts;
pub mod db;
pub mod session_store;

use std::io::Cursor;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

use base64::Engine as _;
use grammers_client::client::{LoginToken, PasswordToken};
use grammers_client::media::{Downloadable, Media};
use grammers_client::message::{InputMessage, InputReactions};
use grammers_client::peer::Peer;
use grammers_client::update::Update;
use grammers_client::{Client, SignInError};
use grammers_mtsender::{ConnectionParams, SenderPool, UpdatesConfiguration};
use grammers_session::types::{PeerAuth, PeerId, PeerKind, PeerRef};
use grammers_session::Session as _;
use grammers_tl_types as tl;
use qrcodegen::{QrCode, QrCodeEcc};

pub use accounts::TelegramAccountSummary;
pub use db::{
    TelegramBotCommand, TelegramButtonItem, TelegramContact, TelegramDb, TelegramDialog,
    TelegramFolder, TelegramLinkItem, TelegramMember, TelegramMessage, TelegramProfile,
    TelegramTextEntity,
};
pub use session_store::{FileBackedSession, TelegramApiConfig, TelegramApiSource};

/// Sự kiện realtime MTProto đẩy từ vòng lắng nghe nền lên UI DPChat hoặc Trạm NUC 24/7.
#[derive(Clone, Debug)]
pub enum TelegramRealtimeEvent {
    NewMessage(TelegramMessage),
    MessageEdited(TelegramMessage),
    MessagesDeleted {
        channel_id: Option<i64>,
        msg_ids: Vec<i32>,
    },
    UserTyping {
        peer_id: i64,
        user_id: i64,
    },
    UserStatus {
        user_id: i64,
        status_text: String,
    },
}

struct PeerAvatarDownload {
    loc: tl::enums::InputFileLocation,
    dc_id: i32,
}

impl Downloadable for PeerAvatarDownload {
    fn to_raw_input_location(&self) -> Option<tl::enums::InputFileLocation> {
        Some(self.loc.clone())
    }
    fn dc_id(&self) -> Option<i32> {
        (self.dc_id > 0).then_some(self.dc_id)
    }
}

fn format_user_status(status: &tl::enums::UserStatus) -> String {
    match status {
        tl::enums::UserStatus::Online(_) => "Trực tuyến".to_string(),
        tl::enums::UserStatus::Recently(_) => "Truy cập gần đây".to_string(),
        tl::enums::UserStatus::LastWeek(_) => "Truy cập trong tuần".to_string(),
        tl::enums::UserStatus::LastMonth(_) => "Truy cập trong tháng".to_string(),
        tl::enums::UserStatus::Offline(o) => {
            let secs = o.was_online as i64;
            if secs <= 0 {
                return String::new();
            }
            let now_s = now_ms() / 1000;
            let diff = (now_s - secs).max(0);
            if diff < 60 {
                "Vừa truy cập".to_string()
            } else if diff < 3600 {
                format!("Truy cập {} phút trước", diff / 60)
            } else if diff < 86_400 {
                format!("Truy cập {} giờ trước", diff / 3600)
            } else {
                format!("Truy cập {} ngày trước", diff / 86_400)
            }
        }
        tl::enums::UserStatus::Empty => String::new(),
    }
}

fn peer_bare_id_from_enum(peer: &tl::enums::Peer) -> i64 {
    match peer {
        tl::enums::Peer::User(u) => u.user_id,
        tl::enums::Peer::Chat(c) => c.chat_id,
        tl::enums::Peer::Channel(c) => c.channel_id,
    }
}

/// Kết quả mỗi lần yêu cầu/kiểm tra phiên QR Telegram (`auth.exportLoginToken`).
#[derive(Clone, Debug)]
pub enum TelegramQrStep {
    /// Hiển thị ảnh PNG QR (base64) cho người dùng quét trên app Telegram điện thoại.
    Waiting {
        qr_png_b64: String,
        expires_unix: i32,
    },
    /// Tài khoản có bật mật khẩu 2FA đám mây — cần nhập mật khẩu để hoàn tất.
    PasswordRequired { hint: String },
    /// Đã đăng nhập thành công!
    Authorized(TelegramProfile),
}

/// Trạng thái bước xác thực bằng Số điện thoại + OTP.
#[derive(Clone, Debug)]
pub enum TelegramPhoneSignInResult {
    Authorized(TelegramProfile),
    PasswordRequired { hint: String },
}

struct LiveClientHandle {
    api_id: i32,
    api_hash: String,
    session: Arc<FileBackedSession>,
    client: Client,
    runner_task: tokio::task::JoinHandle<()>,
    updates_task: tokio::task::JoinHandle<()>,
}

pub struct TelegramCore {
    pub data_dir: PathBuf,
    pub base_tg_dir: PathBuf,
    pub tg_dir: PathBuf,
    pub db: Arc<TelegramDb>,
    profile: Mutex<Option<TelegramProfile>>,
    live: tokio::sync::Mutex<Option<LiveClientHandle>>,
    pending_phone_token: Mutex<Option<LoginToken>>,
    pending_password_token: Mutex<Option<PasswordToken>>,
    events_tx: tokio::sync::broadcast::Sender<TelegramRealtimeEvent>,
}

fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

fn render_qr_png_b64(url: &str) -> Result<String, String> {
    let qr = QrCode::encode_text(url, QrCodeEcc::Medium)
        .map_err(|e| format!("không vẽ được mã QR Telegram: {e}"))?;
    let size = qr.size();
    let border = 3i32;
    let scale = 6u32;
    let dim = ((size + border * 2) as u32) * scale;
    let mut img = image::RgbImage::from_pixel(dim, dim, image::Rgb([255, 255, 255]));
    for y in 0..size {
        for x in 0..size {
            if qr.get_module(x, y) {
                let px0 = ((x + border) as u32) * scale;
                let py0 = ((y + border) as u32) * scale;
                for dy in 0..scale {
                    for dx in 0..scale {
                        img.put_pixel(px0 + dx, py0 + dy, image::Rgb([15, 23, 42]));
                    }
                }
            }
        }
    }
    let mut buf = Cursor::new(Vec::new());
    image::DynamicImage::ImageRgb8(img)
        .write_to(&mut buf, image::ImageFormat::Png)
        .map_err(|e| format!("mã hoá PNG QR Telegram lỗi: {e}"))?;
    Ok(base64::engine::general_purpose::STANDARD.encode(buf.into_inner()))
}

impl TelegramCore {
    pub fn open(data_dir: &Path) -> Result<Self, String> {
        let base_tg_dir = data_dir.join("platforms").join("telegram");
        let tg_dir = accounts::active_account_dir(&base_tg_dir);
        Self::open_in_dir(data_dir, tg_dir)
    }

    pub fn open_in_dir(data_dir: &Path, tg_dir: PathBuf) -> Result<Self, String> {
        let base_tg_dir = data_dir.join("platforms").join("telegram");
        std::fs::create_dir_all(tg_dir.join("media-cache"))
            .map_err(|e| format!("tạo thư mục telegram: {e}"))?;
        let db = Arc::new(TelegramDb::open(&tg_dir.join("telegram.db"))?);
        let cached_prof = db.load_profile();
        if let Some(ref prof) = cached_prof {
            if accounts::list_accounts(&base_tg_dir).is_empty() {
                let _ = accounts::register_or_update_account(&base_tg_dir, &tg_dir, prof, true);
            }
        }
        let (events_tx, _) = tokio::sync::broadcast::channel(256);
        Ok(Self {
            data_dir: data_dir.to_path_buf(),
            base_tg_dir,
            tg_dir,
            db,
            profile: Mutex::new(cached_prof),
            live: tokio::sync::Mutex::new(None),
            pending_phone_token: Mutex::new(None),
            pending_password_token: Mutex::new(None),
            events_tx,
        })
    }

    pub fn list_accounts(&self) -> Vec<TelegramAccountSummary> {
        accounts::list_accounts(&self.base_tg_dir)
    }

    pub fn set_account_pin(
        &self,
        user_id: i64,
        old_pin: Option<&str>,
        new_pin: &str,
    ) -> Result<(), String> {
        accounts::set_account_pin(&self.base_tg_dir, user_id, old_pin, new_pin)
    }

    pub fn switch_account_with_pin(&self, target_user_id: i64, pin: &str) -> Result<PathBuf, String> {
        accounts::switch_account_with_pin(&self.base_tg_dir, target_user_id, pin)
    }

    pub fn prepare_new_account_dir(&self) -> Result<PathBuf, String> {
        accounts::prepare_new_account_dir(&self.base_tg_dir)
    }

    /// Ngắt kết nối `SenderPool` hiện tại mà KHÔNG đăng xuất hay xoá tệp phiên (dùng khi chuyển tài khoản Telegram).
    pub async fn disconnect_only(&self) {
        let mut guard = self.live.lock().await;
        if let Some(h) = guard.take() {
            h.session.persist_now();
            h.client.disconnect();
            h.runner_task.abort();
            h.updates_task.abort();
        }
    }

    pub fn subscribe_events(&self) -> tokio::sync::broadcast::Receiver<TelegramRealtimeEvent> {
        self.events_tx.subscribe()
    }

    /// Giải phóng bộ nhớ đệm SQLite Telegram khi app nhàn rỗi hoặc thu gọn khay.
    pub fn shrink_memory(&self) {
        self.db.shrink_memory();
    }

    pub fn api_config(&self) -> Option<TelegramApiConfig> {
        TelegramApiConfig::load(&self.data_dir)
    }

    /// Nguồn cấu hình Telegram API hiệu lực (`Custom` / `Nuc` / `Embedded`).
    pub fn api_source(&self) -> Option<TelegramApiSource> {
        TelegramApiConfig::effective_source(&self.data_dir)
    }

    /// Kiểm tra bản dựng hiện tại có nhúng sẵn API mặc định của DPChat hay không.
    pub fn has_embedded_api(&self) -> bool {
        TelegramApiConfig::embedded_default().is_some()
    }

    pub fn save_api_config(&self, api_id: i32, api_hash: &str) -> Result<TelegramApiConfig, String> {
        let cfg = TelegramApiConfig {
            api_id,
            api_hash: api_hash.trim().to_string(),
            source: Some("custom".to_string()),
        };
        cfg.save_with_source(&self.data_dir, "custom")?;
        Ok(cfg)
    }

    /// Đồng bộ cấu hình API từ Trạm Intel NUC (hỗ trợ cấp tự động & xoay đổi từ xa):
    /// - Khi `force == false` (chạy ngầm): không ghi đè nếu người dùng đã chủ động nhập API riêng (`Custom`).
    /// - Nếu cặp API từ NUC khớp sẵn với cấu hình nhúng/NUC hiện tại → bỏ qua (trả `Ok(false)`).
    /// - Nếu NUC có cặp API mới hơn hoặc bản dựng chưa nhúng → ghi ra `telegram-api.json` (`source = "nuc"`) và trả `Ok(true)`.
    pub fn save_api_config_from_nuc(
        &self,
        api_id: i32,
        api_hash: &str,
        force: bool,
    ) -> Result<bool, String> {
        let hash_clean = api_hash.trim();
        let incoming = TelegramApiConfig {
            api_id,
            api_hash: hash_clean.to_string(),
            source: Some("nuc".to_string()),
        };
        if !incoming.is_valid() {
            return Err("Cấu hình API từ NUC không hợp lệ".into());
        }
        if let Some(local) = TelegramApiConfig::load_local(&self.data_dir) {
            if !force && local.source.as_deref() != Some("nuc") {
                return Ok(false);
            }
            if local.api_id == incoming.api_id
                && local.api_hash == incoming.api_hash
                && local.source.as_deref() == Some("nuc")
            {
                return Ok(false);
            }
        } else if !force {
            if let Some(emb) = TelegramApiConfig::embedded_default() {
                if emb.api_id == incoming.api_id && emb.api_hash == incoming.api_hash {
                    return Ok(false);
                }
            }
        }
        incoming.save_with_source(&self.data_dir, "nuc")?;
        Ok(true)
    }

    /// Xoá tệp `telegram-api.json` cục bộ để quay về dùng cấu hình API mặc định nhúng sẵn của DPChat.
    pub fn reset_api_to_default(&self) -> Result<Option<TelegramApiConfig>, String> {
        TelegramApiConfig::clear_local(&self.data_dir)?;
        Ok(self.api_config())
    }

    pub fn session_file_path(&self) -> PathBuf {
        self.tg_dir.join("mtproto-session.json")
    }

    pub fn current_profile(&self) -> Option<TelegramProfile> {
        self.profile.lock().ok().and_then(|g| g.clone())
    }

    fn set_profile(&self, prof: Option<TelegramProfile>) {
        if let Some(ref p) = prof {
            self.db.save_profile(p);
        }
        if let Ok(mut g) = self.profile.lock() {
            *g = prof;
        }
    }

    pub fn last_auto_sync_ts(&self) -> i64 {
        self.db
            .setting("last_auto_sync_ts")
            .and_then(|s| s.parse::<i64>().ok())
            .unwrap_or(0)
    }

    /// Đảm bảo kết nối `SenderPool` + `Client` sẵn sàng theo cặp `API_ID` / `API_HASH` đã cấu hình.
    async fn ensure_client(&self) -> Result<(Client, Arc<FileBackedSession>, i32, String), String> {
        let cfg = self.api_config().ok_or_else(|| {
            "Chưa cấu hình API_ID và API_HASH Telegram (tạo miễn phí tại https://my.telegram.org/apps)".to_string()
        })?;
        let mut guard = self.live.lock().await;
        if let Some(ref h) = *guard {
            if h.api_id == cfg.api_id && h.api_hash == cfg.api_hash && !h.runner_task.is_finished()
            {
                return Ok((
                    h.client.clone(),
                    h.session.clone(),
                    h.api_id,
                    h.api_hash.clone(),
                ));
            }
            h.client.disconnect();
            h.runner_task.abort();
            h.updates_task.abort();
        }
        let session = Arc::new(FileBackedSession::open(self.session_file_path()));
        let conn_params = ConnectionParams {
            device_model: if cfg!(target_os = "windows") {
                "DPChat Desktop".to_string()
            } else if cfg!(target_os = "macos") {
                "DPChat macOS".to_string()
            } else {
                "DPChat Vault (Linux)".to_string()
            },
            system_version: match std::env::consts::OS {
                "windows" => "Windows x64".to_string(),
                "macos" => "macOS".to_string(),
                "linux" => "Linux x64".to_string(),
                other => other.to_string(),
            },
            app_version: option_env!("DPCHAT_APP_VERSION")
                .unwrap_or(env!("CARGO_PKG_VERSION"))
                .to_string(),
            system_lang_code: "vi".to_string(),
            lang_code: "vi".to_string(),
            ..ConnectionParams::default()
        };
        let SenderPool {
            runner,
            handle,
            updates,
        } = SenderPool::with_configuration(Arc::clone(&session), cfg.api_id, conn_params);
        let client = Client::new(handle);
        let runner_task = tokio::spawn(async move {
            runner.run().await;
        });
        let client_u = client.clone();
        let db_u = self.db.clone();
        let tx_u = self.events_tx.clone();
        let media_dir_u = self.tg_dir.join("media-cache");
        let updates_task = tokio::spawn(async move {
            let Ok(mut stream) = client_u
                .stream_updates(
                    updates,
                    UpdatesConfiguration {
                        catch_up: false,
                        ..Default::default()
                    },
                )
                .await
            else {
                return;
            };
            while let Ok(upd) = stream.next().await {
                match upd {
                    Update::NewMessage(m) => {
                        let pid = m.peer_id().bare_id_unchecked();
                        let mut conv = convert_message(pid, &m);
                        // Nếu có ảnh: tải ngay bản .jpg vào media-cache (chống mất khi bị xoá 2 chiều!)
                        if conv.msg_type == "photo" {
                            if let Some(media) = m.media() {
                                let dest = media_dir_u.join(format!("img_{}_{}.jpg", pid, conv.msg_id));
                                if !dest.is_file() {
                                    let _ = client_u.download_media(&media, &dest).await;
                                }
                                if dest.is_file() {
                                    conv.media_path = dest.to_string_lossy().to_string();
                                }
                            }
                        }
                        db_u.upsert_messages(&[conv.clone()]);
                        let _ = tx_u.send(TelegramRealtimeEvent::NewMessage(conv));
                    }
                    Update::MessageEdited(m) => {
                        let pid = m.peer_id().bare_id_unchecked();
                        let conv = convert_message(pid, &m);
                        db_u.upsert_messages(&[conv.clone()]);
                        let _ = tx_u.send(TelegramRealtimeEvent::MessageEdited(conv));
                    }
                    Update::MessageDeleted(del) => {
                        let cid = del.channel_id();
                        let ids: Vec<i32> = del.messages().to_vec();
                        let marked = db_u.mark_deleted_remote(cid, &ids);
                        if marked > 0 {
                            let _ = tx_u.send(TelegramRealtimeEvent::MessagesDeleted {
                                channel_id: cid,
                                msg_ids: ids,
                            });
                        }
                    }
                    Update::Raw(raw_upd) => match &raw_upd.raw {
                        tl::enums::Update::UserTyping(u) => {
                            let _ = tx_u.send(TelegramRealtimeEvent::UserTyping {
                                peer_id: u.user_id,
                                user_id: u.user_id,
                            });
                        }
                        tl::enums::Update::ChatUserTyping(u) => {
                            let _ = tx_u.send(TelegramRealtimeEvent::UserTyping {
                                peer_id: u.chat_id,
                                user_id: peer_bare_id_from_enum(&u.from_id),
                            });
                        }
                        tl::enums::Update::ChannelUserTyping(u) => {
                            let _ = tx_u.send(TelegramRealtimeEvent::UserTyping {
                                peer_id: u.channel_id,
                                user_id: peer_bare_id_from_enum(&u.from_id),
                            });
                        }
                        tl::enums::Update::UserStatus(u) => {
                            let status_text = format_user_status(&u.status);
                            db_u.update_dialog_status(u.user_id, &status_text);
                            let _ = tx_u.send(TelegramRealtimeEvent::UserStatus {
                                user_id: u.user_id,
                                status_text,
                            });
                        }
                        _ => {}
                    },
                    _ => {}
                }
            }
        });
        let ret = (
            client.clone(),
            session.clone(),
            cfg.api_id,
            cfg.api_hash.clone(),
        );
        *guard = Some(LiveClientHandle {
            api_id: cfg.api_id,
            api_hash: cfg.api_hash,
            session,
            client,
            runner_task,
            updates_task,
        });
        Ok(ret)
    }

    async fn fetch_and_store_me(&self, client: &Client, session: &FileBackedSession) -> Result<TelegramProfile, String> {
        let me = client
            .get_me()
            .await
            .map_err(|e| format!("Không lấy được hồ sơ Telegram: {e}"))?;
        let prof = TelegramProfile {
            user_id: me.id().bare_id_unchecked(),
            first_name: me.first_name().unwrap_or("").to_string(),
            last_name: me.last_name().unwrap_or("").to_string(),
            username: me.username().unwrap_or("").to_string(),
            phone: me.phone().unwrap_or("").to_string(),
        };
        self.set_profile(Some(prof.clone()));
        let _ = accounts::register_or_update_account(&self.base_tg_dir, &self.tg_dir, &prof, true);
        session.persist_now();
        Ok(prof)
    }

    /// Khôi phục phiên Telegram đã lưu khi mở DPChat (nếu có tệp phiên + `API_ID`/`API_HASH`).
    pub async fn restore_and_verify_session(&self) -> Option<TelegramProfile> {
        if !self.session_file_path().is_file() || self.api_config().is_none() {
            return None;
        }
        let (client, session, _, _) = self.ensure_client().await.ok()?;
        if !session.has_auth_keys() {
            return None;
        }
        match client.is_authorized().await {
            Ok(true) => match self.fetch_and_store_me(&client, &session).await {
                Ok(p) => Some(p),
                Err(_) => self.current_profile(),
            },
            Ok(false) => {
                self.set_profile(None);
                None
            }
            Err(_) => self.current_profile(),
        }
    }

    /// Gọi `auth.exportLoginToken` để sinh mã QR đăng nhập chuẩn Telegram PC hoặc xác nhận khi điện thoại đã quét.
    pub async fn poll_qr_login(&self) -> Result<TelegramQrStep, String> {
        let (client, session, api_id, api_hash) = self.ensure_client().await?;
        let req = tl::functions::auth::ExportLoginToken {
            api_id,
            api_hash: api_hash.clone(),
            except_ids: Vec::new(),
        };
        let res = match client.invoke(&req).await {
            Ok(v) => v,
            Err(err) if err.is("SESSION_PASSWORD_NEEDED") => {
                let hint = self.prepare_2fa_password_token(&client).await?;
                return Ok(TelegramQrStep::PasswordRequired { hint });
            }
            Err(e) => return Err(format!("Lỗi tạo/kiểm tra QR Telegram: {e}")),
        };

        match res {
            tl::enums::auth::LoginToken::Token(tok) => {
                let b64_tok = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(&tok.token);
                let url = format!("tg://login?token={b64_tok}");
                let qr_png_b64 = render_qr_png_b64(&url)?;
                Ok(TelegramQrStep::Waiting {
                    qr_png_b64,
                    expires_unix: tok.expires,
                })
            }
            tl::enums::auth::LoginToken::MigrateTo(mig) => {
                let _ = session.set_home_dc_id(mig.dc_id).await;
                let imp = tl::functions::auth::ImportLoginToken { token: mig.token };
                match client.invoke_in_dc(mig.dc_id, &imp).await {
                    Ok(tl::enums::auth::LoginToken::Success(_)) => {
                        let prof = self.fetch_and_store_me(&client, &session).await?;
                        Ok(TelegramQrStep::Authorized(prof))
                    }
                    Ok(tl::enums::auth::LoginToken::Token(tok)) => {
                        let b64_tok =
                            base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(&tok.token);
                        let url = format!("tg://login?token={b64_tok}");
                        let qr_png_b64 = render_qr_png_b64(&url)?;
                        Ok(TelegramQrStep::Waiting {
                            qr_png_b64,
                            expires_unix: tok.expires,
                        })
                    }
                    Ok(tl::enums::auth::LoginToken::MigrateTo(_)) => {
                        Err("Telegram yêu cầu chuyển Data Center lặp lại, vui lòng thử lại".into())
                    }
                    Err(err) if err.is("SESSION_PASSWORD_NEEDED") => {
                        let hint = self.prepare_2fa_password_token(&client).await?;
                        Ok(TelegramQrStep::PasswordRequired { hint })
                    }
                    Err(e) => Err(format!("Lỗi nhập phiên QR tại DC {}: {e}", mig.dc_id)),
                }
            }
            tl::enums::auth::LoginToken::Success(_) => {
                let prof = self.fetch_and_store_me(&client, &session).await?;
                Ok(TelegramQrStep::Authorized(prof))
            }
        }
    }

    async fn prepare_2fa_password_token(&self, client: &Client) -> Result<String, String> {
        let pwd: tl::types::account::Password = client
            .invoke(&tl::functions::account::GetPassword {})
            .await
            .map_err(|e| format!("Không lấy được thông tin 2FA Telegram: {e}"))?
            .into();
        let hint = pwd.hint.clone().unwrap_or_default();
        if let Ok(mut g) = self.pending_password_token.lock() {
            *g = Some(PasswordToken::new(pwd));
        }
        Ok(hint)
    }

    /// Gửi mã OTP tới số điện thoại (định dạng quốc tế, ví dụ `+84912345678`).
    pub async fn request_phone_code(&self, phone: &str) -> Result<(), String> {
        let clean = phone.trim();
        if clean.len() < 8 {
            return Err("Vui lòng nhập số điện thoại quốc tế hợp lệ (ví dụ +84912345678)".into());
        }
        let (client, _, _, api_hash) = self.ensure_client().await?;
        let tok = client
            .request_login_code(clean, &api_hash)
            .await
            .map_err(|e| format!("Không gửi được mã OTP Telegram: {e}"))?;
        if let Ok(mut g) = self.pending_phone_token.lock() {
            *g = Some(tok);
        }
        Ok(())
    }

    /// Xác nhận mã OTP nhận trên ứng dụng Telegram / SMS.
    pub async fn sign_in_phone_code(&self, code: &str) -> Result<TelegramPhoneSignInResult, String> {
        let clean = code.trim();
        if clean.is_empty() {
            return Err("Vui lòng nhập mã xác nhận OTP".into());
        }
        let token = self
            .pending_phone_token
            .lock()
            .ok()
            .and_then(|mut g| g.take())
            .ok_or_else(|| "Chưa yêu cầu mã OTP hoặc phiên OTP đã hết hạn".to_string())?;
        let (client, session, _, _) = self.ensure_client().await?;
        match client.sign_in(&token, clean).await {
            Ok(_) => {
                let prof = self.fetch_and_store_me(&client, &session).await?;
                Ok(TelegramPhoneSignInResult::Authorized(prof))
            }
            Err(SignInError::PasswordRequired(pt)) => {
                let hint = pt.hint().unwrap_or("").to_string();
                if let Ok(mut g) = self.pending_password_token.lock() {
                    *g = Some(pt);
                }
                Ok(TelegramPhoneSignInResult::PasswordRequired { hint })
            }
            Err(SignInError::InvalidCode) => {
                if let Ok(mut g) = self.pending_phone_token.lock() {
                    *g = Some(token);
                }
                Err("Mã xác nhận OTP không đúng, vui lòng kiểm tra lại".into())
            }
            Err(SignInError::SignUpRequired) => {
                Err("Số điện thoại này chưa đăng ký tài khoản Telegram — hãy đăng ký trên app điện thoại trước".into())
            }
            Err(e) => Err(format!("Đăng nhập Telegram thất bại: {e}")),
        }
    }

    /// Xác thực mật khẩu đám mây 2FA (SRP) — dùng chung cho cả luồng QR lẫn luồng SĐT.
    pub async fn submit_2fa_password(&self, password: &str) -> Result<TelegramProfile, String> {
        let pt = self
            .pending_password_token
            .lock()
            .ok()
            .and_then(|mut g| g.take())
            .ok_or_else(|| "Không có phiên 2FA nào đang chờ mật khẩu".to_string())?;
        let (client, session, _, _) = self.ensure_client().await?;
        match client.check_password(pt, password).await {
            Ok(_) => self.fetch_and_store_me(&client, &session).await,
            Err(SignInError::InvalidPassword(next_pt)) => {
                if let Ok(mut g) = self.pending_password_token.lock() {
                    *g = Some(next_pt);
                }
                Err("Mật khẩu 2FA không đúng, vui lòng thử lại".into())
            }
            Err(e) => Err(format!("Xác thực mật khẩu 2FA lỗi: {e}")),
        }
    }

    /// Đồng bộ danh sách Thư mục chat chuẩn Telegram PC (`messages.getDialogFilters`).
    pub async fn sync_folders(&self) -> Result<Vec<TelegramFolder>, String> {
        let (client, _, _, _) = self.ensure_client().await?;
        let res = client
            .invoke(&tl::functions::messages::GetDialogFilters {})
            .await
            .map_err(|e| format!("Không tải được thư mục Telegram: {e}"))?;
        let filters = match res {
            tl::enums::messages::DialogFilters::Filters(f) => f.filters,
        };
        let mut out = vec![TelegramFolder {
            id: 0,
            title: "Tất cả".into(),
            emoticon: String::new(),
            sort_order: 0,
            ..Default::default()
        }];
        for (idx, item) in filters.into_iter().enumerate() {
            match item {
                tl::enums::DialogFilter::Filter(f) => {
                    let title = match f.title {
                        tl::enums::TextWithEntities::Entities(t) => t.text,
                    };
                    out.push(TelegramFolder {
                        id: f.id,
                        title,
                        emoticon: f.emoticon.unwrap_or_default(),
                        contacts: f.contacts,
                        non_contacts: f.non_contacts,
                        groups: f.groups,
                        broadcasts: f.broadcasts,
                        bots: f.bots,
                        exclude_muted: f.exclude_muted,
                        exclude_read: f.exclude_read,
                        exclude_archived: f.exclude_archived,
                        include_peer_ids: f
                            .include_peers
                            .iter()
                            .filter_map(input_peer_bare_id)
                            .collect(),
                        exclude_peer_ids: f
                            .exclude_peers
                            .iter()
                            .filter_map(input_peer_bare_id)
                            .collect(),
                        sort_order: (idx as i32) + 1,
                    });
                }
                tl::enums::DialogFilter::Chatlist(f) => {
                    let title = match f.title {
                        tl::enums::TextWithEntities::Entities(t) => t.text,
                    };
                    out.push(TelegramFolder {
                        id: f.id,
                        title,
                        emoticon: f.emoticon.unwrap_or_default(),
                        include_peer_ids: f
                            .include_peers
                            .iter()
                            .filter_map(input_peer_bare_id)
                            .collect(),
                        sort_order: (idx as i32) + 1,
                        ..Default::default()
                    });
                }
                tl::enums::DialogFilter::Default => {}
            }
        }
        self.db.replace_folders(&out);
        Ok(out)
    }

    /// Đồng bộ danh sách hội thoại Telegram (tối đa `limit`, mặc định 120).
    pub async fn sync_dialogs(&self, limit: usize) -> Result<Vec<TelegramDialog>, String> {
        let (client, session, _, _) = self.ensure_client().await?;
        let me_id = self.current_profile().map(|p| p.user_id).unwrap_or(0);
        let mut iter = client.iter_dialogs();
        let mut out = Vec::new();
        while let Some(d) = iter
            .next()
            .await
            .map_err(|e| format!("Lỗi tải danh sách hội thoại Telegram: {e}"))?
        {
            let peer = d.peer();
            let pref = d.peer_ref();
            let pid = peer.id().bare_id_unchecked();
            let (kind, title, username, phone, is_verified, is_bot, is_group, is_channel, is_saved) =
                match peer {
                    Peer::User(u) => {
                        let is_self = u.is_self() || (me_id != 0 && pid == me_id);
                        let full = if is_self {
                            "Saved Messages".to_string()
                        } else {
                            format!(
                                "{} {}",
                                u.first_name().unwrap_or(""),
                                u.last_name().unwrap_or("")
                            )
                            .trim()
                            .to_string()
                        };
                        (
                            "user".to_string(),
                            if full.is_empty() {
                                format!("User {pid}")
                            } else {
                                full
                            },
                            u.username().unwrap_or("").to_string(),
                            u.phone().unwrap_or("").to_string(),
                            u.verified(),
                            u.is_bot(),
                            false,
                            false,
                            is_self,
                        )
                    }
                    Peer::Group(g) => (
                        "group".to_string(),
                        g.title().unwrap_or("Nhóm Telegram").to_string(),
                        String::new(),
                        String::new(),
                        false,
                        false,
                        true,
                        false,
                        false,
                    ),
                    Peer::Channel(c) => (
                        "channel".to_string(),
                        c.title().to_string(),
                        c.username().unwrap_or("").to_string(),
                        String::new(),
                        false,
                        false,
                        false,
                        true,
                        false,
                    ),
                    Peer::Community(cm) => (
                        "group".to_string(),
                        cm.title().to_string(),
                        String::new(),
                        String::new(),
                        false,
                        false,
                        true,
                        false,
                        false,
                    ),
                };

            let (is_pinned, is_muted, is_archived, unread_count, unread_mentions, last_read_outbox_id, draft_text) =
                match &d.raw {
                    tl::enums::Dialog::Dialog(raw) => {
                        let muted = match &raw.notify_settings {
                            tl::enums::PeerNotifySettings::Settings(ns) => {
                                ns.silent.unwrap_or(false)
                                    || ns.mute_until.unwrap_or(0) > (now_ms() / 1000) as i32
                            }
                        };
                        let draft = match &raw.draft {
                            Some(tl::enums::DraftMessage::Message(dm)) => dm.message.clone(),
                            _ => String::new(),
                        };
                        (
                            raw.pinned,
                            muted,
                            raw.folder_id == Some(1),
                            raw.unread_count,
                            raw.unread_mentions_count,
                            raw.read_outbox_max_id,
                            draft,
                        )
                    }
                    _ => (false, false, false, 0, 0, 0, String::new()),
                };

            let (last_msg_id, last_text, last_sender, last_ts, last_out) =
                if let Some(ref lm) = d.last_message {
                    let preview = summarize_message_preview(lm);
                    let sender = lm
                        .sender()
                        .and_then(|p| p.name().map(str::to_string))
                        .unwrap_or_default();
                    let ts_ms = lm.date().as_millisecond();
                    (lm.id(), preview, sender, ts_ms, lm.outgoing())
                } else {
                    (0, String::new(), String::new(), 0, false)
                };

            let (photo_id, photo_dc_id, status_text) = match peer {
                Peer::User(u) => {
                    let (pid_p, dc) = u
                        .photo()
                        .map(|p| (p.photo_id, p.dc_id))
                        .unwrap_or((0, 0));
                    let st = if u.is_bot() || u.is_self() {
                        String::new()
                    } else {
                        format_user_status(u.status())
                    };
                    (pid_p, dc, st)
                }
                Peer::Group(g) => g
                    .photo()
                    .map(|p| (p.photo_id, p.dc_id, String::new()))
                    .unwrap_or((0, 0, String::new())),
                Peer::Channel(c) => c
                    .photo()
                    .map(|p| (p.photo_id, p.dc_id, String::new()))
                    .unwrap_or((0, 0, String::new())),
                Peer::Community(cm) => cm
                    .photo()
                    .map(|p| (p.photo_id, p.dc_id, String::new()))
                    .unwrap_or((0, 0, String::new())),
            };

            out.push(TelegramDialog {
                peer_id: pid,
                peer_kind: kind,
                access_hash: pref.auth.hash(),
                title,
                username,
                phone,
                is_saved_messages: is_saved,
                is_verified,
                is_bot,
                is_group,
                is_channel,
                is_pinned,
                is_muted,
                is_archived,
                unread_count,
                unread_mentions,
                last_msg_id,
                last_text,
                last_sender,
                last_ts,
                last_out,
                last_read_outbox_id,
                members_count: 0,
                draft_text,
                is_left: false,
                photo_id,
                photo_dc_id,
                status_text,
            });
            if out.len() >= limit {
                break;
            }
        }
        self.db.upsert_dialogs(&out);
        session.persist_now();
        Ok(self.db.list_dialogs())
    }

    fn peer_ref_from_dialog(&self, peer_id: i64) -> Option<PeerRef> {
        let d = self
            .db
            .list_dialogs()
            .into_iter()
            .find(|x| x.peer_id == peer_id)?;
        let id = match d.peer_kind.as_str() {
            "channel" => PeerId::channel_unchecked(peer_id),
            "group" => {
                if d.access_hash != 0 {
                    PeerId::channel_unchecked(peer_id)
                } else {
                    PeerId::chat_unchecked(peer_id)
                }
            }
            _ => PeerId::user_unchecked(peer_id),
        };
        Some(PeerRef {
            id,
            auth: PeerAuth::from_hash(d.access_hash),
        })
    }

    /// Tải lịch sử tin nhắn của một hội thoại Telegram và lưu vào `telegram.db`.
    pub async fn sync_messages(
        &self,
        peer_id: i64,
        limit: usize,
    ) -> Result<Vec<TelegramMessage>, String> {
        let (client, _, _, _) = self.ensure_client().await?;
        let pref = self
            .peer_ref_from_dialog(peer_id)
            .ok_or_else(|| "Không tìm thấy thông tin hội thoại Telegram".to_string())?;
        let mut iter = client.iter_messages(pref);
        let mut fetched = Vec::new();
        while let Some(m) = iter
            .next()
            .await
            .map_err(|e| format!("Lỗi tải tin nhắn Telegram: {e}"))?
        {
            fetched.push(convert_message(peer_id, &m));
            if fetched.len() >= limit {
                break;
            }
        }
        self.db.upsert_messages(&fetched);
        Ok(self.db.messages_for(peer_id, limit.max(80)))
    }

    /// Tải thêm tin nhắn cũ hơn `before_msg_id` từ máy chủ Telegram và gộp vào `telegram.db`.
    pub async fn load_older_messages(
        &self,
        peer_id: i64,
        before_msg_id: i32,
        limit: usize,
    ) -> Result<(Vec<TelegramMessage>, usize), String> {
        let (client, _, _, _) = self.ensure_client().await?;
        let pref = self
            .peer_ref_from_dialog(peer_id)
            .ok_or_else(|| "Không tìm thấy thông tin hội thoại Telegram".to_string())?;
        let anchor = if before_msg_id > 0 {
            before_msg_id
        } else {
            self.db.oldest_msg_id_for(peer_id).unwrap_or(0)
        };
        let mut iter = if anchor > 0 {
            client.iter_messages(pref).offset_id(anchor)
        } else {
            client.iter_messages(pref)
        };
        let mut fetched = Vec::new();
        while let Some(m) = iter
            .next()
            .await
            .map_err(|e| format!("Lỗi tải thêm tin nhắn cũ Telegram: {e}"))?
        {
            if anchor > 0 && m.id() >= anchor {
                continue;
            }
            fetched.push(convert_message(peer_id, &m));
            if fetched.len() >= limit {
                break;
            }
        }
        let added = fetched.len();
        if added > 0 {
            self.db.upsert_messages(&fetched);
        }
        let all = self.db.messages_for(peer_id, 2000);
        Ok((all, added))
    }

    /// Kiểm tra nhanh (< 1ms) avatar của hội thoại đã có sẵn trên đĩa chưa.
    pub fn existing_cached_avatar_path(&self, peer_id: i64, photo_id: i64) -> Option<PathBuf> {
        if photo_id == 0 {
            return None;
        }
        let p = self
            .tg_dir
            .join("media-cache")
            .join(format!("av_{peer_id}_{photo_id}.jpg"));
        p.is_file().then_some(p)
    }

    /// Tải ảnh đại diện nhỏ (160px) của hội thoại Telegram về `media-cache/av_<peer>_<photo>.jpg`.
    pub async fn download_peer_avatar_jpg(&self, peer_id: i64) -> Result<Option<PathBuf>, String> {
        let dlg = self
            .db
            .list_dialogs()
            .into_iter()
            .find(|d| d.peer_id == peer_id)
            .ok_or_else(|| "Không tìm thấy hội thoại Telegram".to_string())?;
        if dlg.photo_id == 0 {
            return Ok(None);
        }
        if let Some(existing) = self.existing_cached_avatar_path(peer_id, dlg.photo_id) {
            return Ok(Some(existing));
        }
        let (client, _, _, _) = self.ensure_client().await?;
        let pref = self
            .peer_ref_from_dialog(peer_id)
            .ok_or_else(|| "Không tạo được PeerRef".to_string())?;
        let dest = self
            .tg_dir
            .join("media-cache")
            .join(format!("av_{peer_id}_{}.jpg", dlg.photo_id));
        let tmp = self
            .tg_dir
            .join("media-cache")
            .join(format!("av_{peer_id}_{}.raw", dlg.photo_id));
        let loc = tl::types::InputPeerPhotoFileLocation {
            big: false,
            peer: pref.into(),
            photo_id: dlg.photo_id,
        }
        .into();
        let dl = PeerAvatarDownload {
            loc,
            dc_id: dlg.photo_dc_id,
        };
        if let Err(e) = client.download_media(&dl, &tmp).await {
            let _ = std::fs::remove_file(&tmp);
            return Err(format!("Tải avatar Telegram lỗi: {e}"));
        }
        let conv = copy_or_convert_to_jpg(&tmp, &dest);
        let _ = std::fs::remove_file(&tmp);
        conv?;
        Ok(Some(dest))
    }

    /// Kiểm tra nhanh (< 1ms) ảnh preview / sticker / thumbnail video đã nằm sẵn trên đĩa chưa.
    pub fn existing_cached_media_path(
        &self,
        peer_id: i64,
        msg_id: i32,
        msg_type: &str,
    ) -> Option<PathBuf> {
        let dir = self.tg_dir.join("media-cache");
        let candidates = match msg_type {
            "sticker" => vec![
                dir.join(format!("stk_{peer_id}_{msg_id}.png")),
                dir.join(format!("img_{peer_id}_{msg_id}.jpg")),
            ],
            "video" => vec![dir.join(format!("vthumb_{peer_id}_{msg_id}.jpg"))],
            _ => vec![dir.join(format!("img_{peer_id}_{msg_id}.jpg"))],
        };
        candidates.into_iter().find(|p| p.is_file())
    }

    /// Tải preview nhẹ (ảnh `.jpg`, sticker `.png` nền trong suốt hoặc ảnh bìa video `.jpg`) về `media-cache/`.
    pub async fn download_media_preview(
        &self,
        peer_id: i64,
        msg_id: i32,
        msg_type: &str,
    ) -> Result<PathBuf, String> {
        if let Some(existing) = self.existing_cached_media_path(peer_id, msg_id, msg_type) {
            return Ok(existing);
        }
        if msg_type == "photo" {
            return self.download_message_media(peer_id, msg_id, true).await;
        }
        let (client, _, _, _) = self.ensure_client().await?;
        let pref = self
            .peer_ref_from_dialog(peer_id)
            .ok_or_else(|| "Không tìm thấy hội thoại Telegram".to_string())?;
        let list = client
            .get_messages_by_id(pref, &[msg_id])
            .await
            .map_err(|e| format!("Không lấy được tin nhắn Telegram #{msg_id}: {e}"))?;
        let msg = list
            .into_iter()
            .flatten()
            .next()
            .ok_or_else(|| format!("Không tìm thấy tin nhắn #{msg_id}"))?;
        let media = msg
            .media()
            .ok_or_else(|| "Tin nhắn không có media".to_string())?;
        let dir = self.tg_dir.join("media-cache");
        match media {
            Media::Photo(_) => self.download_message_media(peer_id, msg_id, true).await,
            Media::Sticker(stk) => {
                let dest = dir.join(format!("stk_{peer_id}_{msg_id}.png"));
                let tmp = dir.join(format!("stk_{peer_id}_{msg_id}.raw"));
                let mime = stk.document.mime_type().unwrap_or("");
                let use_thumb = stk.is_animated()
                    || mime.contains("tgsticker")
                    || mime.starts_with("video/");
                if use_thumb {
                    let thumbs = stk.document.thumbs();
                    let best = thumbs
                        .into_iter()
                        .max_by_key(|t| t.size())
                        .ok_or_else(|| "Sticker động không có ảnh thu nhỏ".to_string())?;
                    client
                        .download_media(&best, &tmp)
                        .await
                        .map_err(|e| format!("Tải thumbnail sticker lỗi: {e}"))?;
                } else {
                    client
                        .download_media(&stk.document, &tmp)
                        .await
                        .map_err(|e| format!("Tải sticker lỗi: {e}"))?;
                }
                let conv = copy_or_convert_to_png(&tmp, &dest);
                let _ = std::fs::remove_file(&tmp);
                conv?;
                self.db
                    .update_media_path(peer_id, msg_id, &dest.to_string_lossy());
                Ok(dest)
            }
            Media::Document(doc) => {
                let dest = dir.join(format!("vthumb_{peer_id}_{msg_id}.jpg"));
                let tmp = dir.join(format!("vthumb_{peer_id}_{msg_id}.raw"));
                let thumbs = doc.thumbs();
                let best = thumbs
                    .into_iter()
                    .max_by_key(|t| t.size())
                    .ok_or_else(|| "Video/Tệp không có ảnh bìa thu nhỏ".to_string())?;
                client
                    .download_media(&best, &tmp)
                    .await
                    .map_err(|e| format!("Tải ảnh bìa video lỗi: {e}"))?;
                let conv = copy_or_convert_to_jpg(&tmp, &dest);
                let _ = std::fs::remove_file(&tmp);
                conv?;
                Ok(dest)
            }
            _ => Err("Loại media này không hỗ trợ ảnh xem trước".to_string()),
        }
    }

    /// Tìm kiếm toàn cục tin nhắn trên toàn bộ tài khoản Telegram (kết hợp SQLite cục bộ + MTProto `search_all_messages`).
    pub async fn search_global_messages(
        &self,
        query: &str,
        limit: usize,
    ) -> Result<Vec<TelegramMessage>, String> {
        let q = query.trim();
        if q.is_empty() {
            return Ok(Vec::new());
        }
        let mut results = self.db.search_local_global(q, limit);
        if let Ok((client, _, _, _)) = self.ensure_client().await {
            let mut iter = client.search_all_messages().query(q);
            let mut remote = Vec::new();
            while let Ok(Some(m)) = iter.next().await {
                let pid = m.peer_id().bare_id_unchecked();
                remote.push(convert_message(pid, &m));
                if remote.len() >= limit {
                    break;
                }
            }
            if !remote.is_empty() {
                self.db.upsert_messages(&remote);
                for rm in remote {
                    if !results
                        .iter()
                        .any(|x| x.peer_id == rm.peer_id && x.msg_id == rm.msg_id)
                    {
                        results.push(rm);
                    }
                }
                results.sort_by(|a, b| b.ts.cmp(&a.ts));
                results.truncate(limit);
            }
        }
        Ok(results)
    }

    /// Gửi tin nhắn chữ tới một hội thoại Telegram (hỗ trợ trả lời `reply_to_id` và cú pháp định dạng nhanh `**đậm**`, `__nghiêng__`, `~~gạch~~`, `` `code` ``, `||spoiler||`).
    pub async fn send_text_message(
        &self,
        peer_id: i64,
        text: &str,
        reply_to_id: Option<i32>,
    ) -> Result<TelegramMessage, String> {
        let clean = text.trim();
        if clean.is_empty() {
            return Err("Nội dung tin nhắn trống".into());
        }
        let (client, _, _, _) = self.ensure_client().await?;
        let pref = self
            .peer_ref_from_dialog(peer_id)
            .ok_or_else(|| "Không tìm thấy hội thoại Telegram để gửi".to_string())?;
        let (plain, entities) = parse_quick_formatting(clean);
        let mut input = if entities.is_empty() {
            InputMessage::new().text(clean)
        } else {
            InputMessage::new().text(plain).fmt_entities(entities)
        };
        if let Some(rid) = reply_to_id {
            input = input.reply_to(Some(rid));
        }
        let sent = client
            .send_message(pref, input)
            .await
            .map_err(|e| format!("Gửi tin nhắn Telegram thất bại: {e}"))?;
        let msg = convert_message(peer_id, &sent);
        self.db.upsert_messages(&[msg.clone()]);
        Ok(msg)
    }

    /// Gửi tin nhắn hẹn giờ chuẩn Telegram Cloud (`schedule_date` — máy chủ Telegram tự phát đúng giờ kể cả khi tắt PC).
    pub async fn send_text_message_scheduled(
        &self,
        peer_id: i64,
        text: &str,
        reply_to_id: Option<i32>,
        schedule_unix_secs: i64,
    ) -> Result<i32, String> {
        let clean = text.trim();
        if clean.is_empty() {
            return Err("Nội dung tin nhắn trống".into());
        }
        let now_s = now_ms() / 1000;
        if schedule_unix_secs <= now_s + 15 {
            return Err("Thời điểm hẹn giờ Telegram phải lớn hơn hiện tại ít nhất 15 giây".into());
        }
        let (client, _, _, _) = self.ensure_client().await?;
        let pref = self
            .peer_ref_from_dialog(peer_id)
            .ok_or_else(|| "Không tìm thấy hội thoại Telegram để hẹn giờ".to_string())?;
        let (plain, entities) = parse_quick_formatting(clean);
        let mut input = if entities.is_empty() {
            InputMessage::new().text(clean)
        } else {
            InputMessage::new().text(plain).fmt_entities(entities)
        };
        if let Some(rid) = reply_to_id {
            input = input.reply_to(Some(rid));
        }
        let when = UNIX_EPOCH + std::time::Duration::from_secs(schedule_unix_secs as u64);
        input = input.schedule_date(Some(when));
        let sent = client
            .send_message(pref, input)
            .await
            .map_err(|e| format!("Hẹn giờ gửi tin trên Telegram Cloud thất bại: {e}"))?;
        Ok(sent.id())
    }

    /// Gửi ảnh (nén chuẩn Telegram) hoặc tệp/video bất kỳ qua `client.upload_file`.
    pub async fn send_media_file(
        &self,
        peer_id: i64,
        file_path: &Path,
        as_photo: bool,
        caption: &str,
        reply_to_id: Option<i32>,
    ) -> Result<TelegramMessage, String> {
        if !file_path.is_file() {
            return Err(format!("Không tìm thấy tệp {}", file_path.display()));
        }
        let (client, _, _, _) = self.ensure_client().await?;
        let pref = self
            .peer_ref_from_dialog(peer_id)
            .ok_or_else(|| "Không tìm thấy hội thoại Telegram để gửi tệp".to_string())?;
        let uploaded = client
            .upload_file(file_path)
            .await
            .map_err(|e| format!("Tải tệp lên Telegram thất bại: {e}"))?;
        let mut input = InputMessage::new().text(caption.trim());
        input = if as_photo {
            input.photo(uploaded)
        } else {
            input.document(uploaded)
        };
        if let Some(rid) = reply_to_id {
            input = input.reply_to(Some(rid));
        }
        let sent = client
            .send_message(pref, input)
            .await
            .map_err(|e| format!("Gửi media Telegram thất bại: {e}"))?;
        let mut msg = convert_message(peer_id, &sent);
        if as_photo {
            let dest = self.media_file_path(peer_id, msg.msg_id, "jpg");
            if copy_or_convert_to_jpg(file_path, &dest).is_ok() {
                msg.media_path = dest.to_string_lossy().to_string();
            }
        }
        self.db.upsert_messages(&[msg.clone()]);
        Ok(msg)
    }

    /// Gửi tin nhắn thoại `.ogg` (Opus 48 kHz mono) chuẩn Telegram Voice Note (`DocumentAttributeAudio { voice: true }`).
    pub async fn send_voice_ogg(
        &self,
        peer_id: i64,
        ogg_path: &Path,
        duration_secs: u64,
        waveform_5bit: Vec<u8>,
        reply_to_id: Option<i32>,
    ) -> Result<TelegramMessage, String> {
        if !ogg_path.is_file() {
            return Err("Không tìm thấy tệp ghi âm .ogg".into());
        }
        let (client, _, _, _) = self.ensure_client().await?;
        let pref = self
            .peer_ref_from_dialog(peer_id)
            .ok_or_else(|| "Không tìm thấy hội thoại Telegram để gửi thoại".to_string())?;
        let uploaded = client
            .upload_file(ogg_path)
            .await
            .map_err(|e| format!("Tải tin nhắn thoại lên Telegram thất bại: {e}"))?;
        let mut input = InputMessage::new()
            .text("")
            .mime_type("audio/ogg")
            .document(uploaded)
            .attribute(grammers_client::media::Attribute::Voice {
                duration: std::time::Duration::from_secs(duration_secs.max(1)),
                waveform: if waveform_5bit.is_empty() {
                    None
                } else {
                    Some(waveform_5bit)
                },
            });
        if let Some(rid) = reply_to_id {
            input = input.reply_to(Some(rid));
        }
        let sent = client
            .send_message(pref, input)
            .await
            .map_err(|e| format!("Gửi tin nhắn thoại Telegram thất bại: {e}"))?;
        let mut msg = convert_message(peer_id, &sent);
        msg.msg_type = "voice".into();
        let dest = self
            .tg_dir
            .join("media-cache")
            .join(format!("voice_{peer_id}_{}.ogg", msg.msg_id));
        if let Some(parent) = dest.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        if std::fs::copy(ogg_path, &dest).is_ok() {
            msg.media_path = dest.to_string_lossy().to_string();
        }
        self.db.upsert_messages(&[msg.clone()]);
        Ok(msg)
    }

    pub fn media_file_path(&self, peer_id: i64, msg_id: i32, ext: &str) -> PathBuf {
        self.tg_dir
            .join("media-cache")
            .join(format!("img_{peer_id}_{msg_id}.{ext}"))
    }

    /// Tải ảnh (luôn xuất `.jpg` chuẩn DPChat) hoặc tệp gốc của một tin nhắn Telegram về `media-cache/`.
    pub async fn download_message_media(
        &self,
        peer_id: i64,
        msg_id: i32,
        as_jpg: bool,
    ) -> Result<PathBuf, String> {
        let existing_jpg = self.media_file_path(peer_id, msg_id, "jpg");
        if as_jpg && existing_jpg.is_file() {
            self.db
                .update_media_path(peer_id, msg_id, &existing_jpg.to_string_lossy());
            return Ok(existing_jpg);
        }
        let (client, _, _, _) = self.ensure_client().await?;
        let pref = self
            .peer_ref_from_dialog(peer_id)
            .ok_or_else(|| "Không tìm thấy hội thoại Telegram".to_string())?;
        let list = client
            .get_messages_by_id(pref, &[msg_id])
            .await
            .map_err(|e| format!("Không lấy được tin nhắn Telegram #{msg_id}: {e}"))?;
        let msg = list
            .into_iter()
            .flatten()
            .next()
            .ok_or_else(|| format!("Không tìm thấy tin nhắn #{msg_id}"))?;
        let media = msg
            .media()
            .ok_or_else(|| "Tin nhắn này không có ảnh hay tệp đính kèm".to_string())?;
        if as_jpg {
            let tmp = self.media_file_path(peer_id, msg_id, "raw");
            client
                .download_media(&media, &tmp)
                .await
                .map_err(|e| format!("Tải ảnh Telegram lỗi: {e}"))?;
            copy_or_convert_to_jpg(&tmp, &existing_jpg)?;
            let _ = std::fs::remove_file(&tmp);
            self.db
                .update_media_path(peer_id, msg_id, &existing_jpg.to_string_lossy());
            Ok(existing_jpg)
        } else {
            let raw_name = extract_doc_filename(&msg)
                .filter(|n| !n.trim().is_empty())
                .unwrap_or_else(|| format!("tg_{peer_id}_{msg_id}.bin"));
            let safe_name: String = raw_name
                .chars()
                .map(|c| {
                    if c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_') {
                        c
                    } else {
                        '_'
                    }
                })
                .take(80)
                .collect();
            let dest = self
                .tg_dir
                .join("media-cache")
                .join(format!("{peer_id}_{msg_id}_{safe_name}"));
            if !dest.is_file() {
                client
                    .download_media(&media, &dest)
                    .await
                    .map_err(|e| format!("Tải tệp Telegram lỗi: {e}"))?;
            }
            self.db
                .update_media_path(peer_id, msg_id, &dest.to_string_lossy());
            Ok(dest)
        }
    }

    /// Chỉnh sửa nội dung tin nhắn đã gửi.
    pub async fn edit_text_message(
        &self,
        peer_id: i64,
        msg_id: i32,
        new_text: &str,
    ) -> Result<(), String> {
        let clean = new_text.trim();
        if clean.is_empty() {
            return Err("Nội dung sửa không được để trống".into());
        }
        let (client, _, _, _) = self.ensure_client().await?;
        let pref = self
            .peer_ref_from_dialog(peer_id)
            .ok_or_else(|| "Không tìm thấy hội thoại Telegram".to_string())?;
        let (plain, entities) = parse_quick_formatting(clean);
        let input = if entities.is_empty() {
            InputMessage::new().text(clean)
        } else {
            InputMessage::new().text(plain.clone()).fmt_entities(entities)
        };
        client
            .edit_message(pref, msg_id, input)
            .await
            .map_err(|e| format!("Sửa tin nhắn Telegram lỗi: {e}"))?;
        self.db.update_message_edited(peer_id, msg_id, if plain.is_empty() { clean } else { &plain });
        Ok(())
    }

    /// Xoá tin nhắn Telegram (`revoke_for_all = true` xoá cho cả 2 phía; `false` xoá chỉ phía mình).
    pub async fn delete_message(
        &self,
        peer_id: i64,
        msg_id: i32,
        revoke_for_all: bool,
    ) -> Result<(), String> {
        let (client, _, _, _) = self.ensure_client().await?;
        let pref = self
            .peer_ref_from_dialog(peer_id)
            .ok_or_else(|| "Không tìm thấy hội thoại Telegram".to_string())?;
        if revoke_for_all || pref.id.kind() == PeerKind::Channel {
            client
                .delete_messages(pref, &[msg_id])
                .await
                .map_err(|e| format!("Xoá tin nhắn Telegram lỗi: {e}"))?;
        } else {
            client
                .invoke(&tl::functions::messages::DeleteMessages {
                    revoke: false,
                    id: vec![msg_id],
                })
                .await
                .map_err(|e| format!("Xoá tin nhắn phía mình lỗi: {e}"))?;
        }
        self.db.move_to_local_trash(peer_id, msg_id);
        Ok(())
    }

    /// Ghim hoặc bỏ ghim một tin nhắn trong cuộc trò chuyện.
    pub async fn pin_or_unpin_message(
        &self,
        peer_id: i64,
        msg_id: i32,
        pin: bool,
    ) -> Result<(), String> {
        let (client, _, _, _) = self.ensure_client().await?;
        let pref = self
            .peer_ref_from_dialog(peer_id)
            .ok_or_else(|| "Không tìm thấy hội thoại Telegram".to_string())?;
        if pin {
            client
                .pin_message(pref, msg_id)
                .await
                .map_err(|e| format!("Ghim tin nhắn Telegram lỗi: {e}"))?;
        } else {
            client
                .unpin_message(pref, msg_id)
                .await
                .map_err(|e| format!("Bỏ ghim tin nhắn Telegram lỗi: {e}"))?;
        }
        self.db.update_message_pinned(peer_id, msg_id, pin);
        Ok(())
    }

    /// Chuyển tiếp tin nhắn sang một cuộc trò chuyện Telegram khác.
    pub async fn forward_message(
        &self,
        from_peer_id: i64,
        msg_id: i32,
        to_peer_id: i64,
    ) -> Result<(), String> {
        let (client, _, _, _) = self.ensure_client().await?;
        let src = self
            .peer_ref_from_dialog(from_peer_id)
            .ok_or_else(|| "Không tìm thấy phòng nguồn".to_string())?;
        let dst = self
            .peer_ref_from_dialog(to_peer_id)
            .ok_or_else(|| "Không tìm thấy phòng đích".to_string())?;
        client
            .forward_messages(dst, &[msg_id], src)
            .await
            .map_err(|e| format!("Chuyển tiếp tin Telegram lỗi: {e}"))?;
        Ok(())
    }

    /// Thả biểu tượng cảm xúc nhanh (Reaction) vào tin nhắn chuẩn Telegram PC.
    pub async fn react_message(
        &self,
        peer_id: i64,
        msg_id: i32,
        emoji: &str,
    ) -> Result<(), String> {
        let (client, _, _, _) = self.ensure_client().await?;
        let pref = self
            .peer_ref_from_dialog(peer_id)
            .ok_or_else(|| "Không tìm thấy hội thoại Telegram".to_string())?;
        client
            .send_reactions(pref, msg_id, InputReactions::emoticon(emoji))
            .await
            .map_err(|e| format!("Thả cảm xúc Telegram lỗi: {e}"))?;
        self.db.update_message_reaction(peer_id, msg_id, emoji);
        Ok(())
    }

    /// Tìm kiếm nội dung tin nhắn trong phòng chat hiện tại (kết hợp máy chủ Telegram + SQLite cục bộ).
    pub async fn search_chat_messages(
        &self,
        peer_id: i64,
        query: &str,
        limit: usize,
    ) -> Result<Vec<TelegramMessage>, String> {
        let q = query.trim();
        if q.is_empty() {
            return Ok(Vec::new());
        }
        let mut results = self.db.search_local_messages(peer_id, q, limit);
        if let (Ok((client, _, _, _)), Some(pref)) =
            (self.ensure_client().await, self.peer_ref_from_dialog(peer_id))
        {
            let mut iter = client.search_messages(pref).query(q);
            let mut remote = Vec::new();
            while let Ok(Some(m)) = iter.next().await {
                remote.push(convert_message(peer_id, &m));
                if remote.len() >= limit {
                    break;
                }
            }
            if !remote.is_empty() {
                self.db.upsert_messages(&remote);
                for rm in remote {
                    if !results.iter().any(|x| x.msg_id == rm.msg_id) {
                        results.push(rm);
                    }
                }
                results.sort_by(|a, b| b.msg_id.cmp(&a.msg_id));
                results.truncate(limit);
            }
        }
        Ok(results)
    }

    /// Đồng bộ danh bạ Telegram (`contacts.getContacts`) cho Tab 1 Danh bạ.
    pub async fn sync_contacts(&self) -> Result<Vec<TelegramContact>, String> {
        let (client, _, _, _) = self.ensure_client().await?;
        let res = client
            .invoke(&tl::functions::contacts::GetContacts { hash: 0 })
            .await
            .map_err(|e| format!("Không tải được danh bạ Telegram: {e}"))?;
        let mut out = Vec::new();
        if let tl::enums::contacts::Contacts::Contacts(c) = res {
            let mut mutual_set = std::collections::HashSet::new();
            for ct in &c.contacts {
                let tl::enums::Contact::Contact(ci) = ct;
                if ci.mutual {
                    mutual_set.insert(ci.user_id);
                }
            }
            for u in c.users {
                if let tl::enums::User::User(ui) = u {
                    if ui.is_self || ui.deleted {
                        continue;
                    }
                    out.push(TelegramContact {
                        user_id: ui.id,
                        access_hash: ui.access_hash.unwrap_or(0),
                        first_name: ui.first_name.unwrap_or_default(),
                        last_name: ui.last_name.unwrap_or_default(),
                        username: ui.username.unwrap_or_default(),
                        phone: ui.phone.unwrap_or_default(),
                        mutual: mutual_set.contains(&ui.id),
                    });
                }
            }
        }
        if !out.is_empty() {
            self.db.upsert_contacts(&out);
            // Đảm bảo có thể mở chat ngay từ Danh bạ kể cả chưa có trong danh sách hội thoại gần đây
            let existing: std::collections::HashSet<i64> =
                self.db.list_dialogs().into_iter().map(|d| d.peer_id).collect();
            let missing_dlgs: Vec<TelegramDialog> = out
                .iter()
                .filter(|ct| !existing.contains(&ct.user_id))
                .map(|ct| TelegramDialog {
                    peer_id: ct.user_id,
                    peer_kind: "user".into(),
                    access_hash: ct.access_hash,
                    title: ct.display_name(),
                    username: ct.username.clone(),
                    phone: ct.phone.clone(),
                    ..Default::default()
                })
                .collect();
            if !missing_dlgs.is_empty() {
                self.db.upsert_dialogs(&missing_dlgs);
            }
        }
        Ok(self.db.list_contacts())
    }

    /// Ghim / bỏ ghim hội thoại trên máy chủ Telegram.
    pub async fn toggle_dialog_pinned(&self, peer_id: i64, pin: bool) -> Result<(), String> {
        let (client, _, _, _) = self.ensure_client().await?;
        let pref = self
            .peer_ref_from_dialog(peer_id)
            .ok_or_else(|| "Không tìm thấy hội thoại Telegram".to_string())?;
        let input_peer: tl::enums::InputPeer = pref.into();
        let _ = client
            .invoke(&tl::functions::messages::ToggleDialogPin {
                pinned: pin,
                peer: tl::enums::InputDialogPeer::Peer(tl::types::InputDialogPeer {
                    peer: input_peer,
                }),
            })
            .await
            .map_err(|e| format!("Ghim/bỏ ghim hội thoại lỗi: {e}"))?;
        self.db
            .update_dialog_flags(peer_id, Some(pin), None, None, None);
        Ok(())
    }

    /// Tắt / bật thông báo hội thoại Telegram.
    pub async fn toggle_dialog_muted(&self, peer_id: i64, mute: bool) -> Result<(), String> {
        let (client, _, _, _) = self.ensure_client().await?;
        let pref = self
            .peer_ref_from_dialog(peer_id)
            .ok_or_else(|| "Không tìm thấy hội thoại Telegram".to_string())?;
        let input_peer: tl::enums::InputPeer = pref.into();
        let mute_until = if mute { i32::MAX } else { 0 };
        let _ = client
            .invoke(&tl::functions::account::UpdateNotifySettings {
                peer: tl::enums::InputNotifyPeer::Peer(tl::types::InputNotifyPeer {
                    peer: input_peer,
                }),
                settings: tl::enums::InputPeerNotifySettings::Settings(
                    tl::types::InputPeerNotifySettings {
                        show_previews: None,
                        silent: Some(mute),
                        mute_until: Some(mute_until),
                        sound: None,
                        stories_muted: None,
                        stories_hide_sender: None,
                        stories_sound: None,
                    },
                ),
            })
            .await
            .map_err(|e| format!("Cập nhật thông báo phòng lỗi: {e}"))?;
        self.db
            .update_dialog_flags(peer_id, None, Some(mute), None, None);
        Ok(())
    }

    /// Lưu trữ / bỏ lưu trữ cuộc trò chuyện (Archive).
    pub async fn toggle_dialog_archived(&self, peer_id: i64, archive: bool) -> Result<(), String> {
        let (client, _, _, _) = self.ensure_client().await?;
        let pref = self
            .peer_ref_from_dialog(peer_id)
            .ok_or_else(|| "Không tìm thấy hội thoại Telegram".to_string())?;
        let input_peer: tl::enums::InputPeer = pref.into();
        let _ = client
            .invoke(&tl::functions::folders::EditPeerFolders {
                folder_peers: vec![tl::enums::InputFolderPeer::Peer(
                    tl::types::InputFolderPeer {
                        peer: input_peer,
                        folder_id: if archive { 1 } else { 0 },
                    },
                )],
            })
            .await
            .map_err(|e| format!("Lưu trữ/bỏ lưu trữ hội thoại lỗi: {e}"))?;
        self.db
            .update_dialog_flags(peer_id, None, None, Some(archive), None);
        Ok(())
    }

    /// Đánh dấu đã đọc lịch sử của cuộc trò chuyện đang mở.
    pub async fn mark_dialog_read(&self, peer_id: i64) -> Result<(), String> {
        let (client, _, _, _) = self.ensure_client().await?;
        let pref = self
            .peer_ref_from_dialog(peer_id)
            .ok_or_else(|| "Không tìm thấy hội thoại Telegram".to_string())?;
        if pref.id.kind() == PeerKind::Channel {
            let _ = client
                .invoke(&tl::functions::channels::ReadHistory {
                    channel: pref.into(),
                    max_id: 0,
                })
                .await;
        } else {
            let _ = client
                .invoke(&tl::functions::messages::ReadHistory {
                    peer: pref.into(),
                    max_id: 0,
                })
                .await;
        }
        self.db
            .update_dialog_flags(peer_id, None, None, None, Some(0));
        Ok(())
    }

    /// Lấy danh sách thành viên của một Nhóm / Siêu nhóm / Kênh Telegram.
    pub async fn list_group_participants(
        &self,
        peer_id: i64,
        limit: usize,
    ) -> Result<Vec<TelegramMember>, String> {
        let (client, _, _, _) = self.ensure_client().await?;
        let pref = self
            .peer_ref_from_dialog(peer_id)
            .ok_or_else(|| "Không tìm thấy nhóm Telegram".to_string())?;
        let mut iter = client.iter_participants(pref);
        let mut out = Vec::new();
        let max_n = limit.clamp(10, 300);
        while let Some(part) = iter
            .next()
            .await
            .map_err(|e| format!("Không tải được danh sách thành viên nhóm: {e}"))?
        {
            let role = match part.role {
                grammers_client::peer::Role::Creator(_) => "creator",
                grammers_client::peer::Role::Admin(_) => "admin",
                grammers_client::peer::Role::Left(_) | grammers_client::peer::Role::Banned(_) => {
                    continue
                }
                _ => "member",
            };
            let u = part.user;
            let (uid, ah) = match &u.raw {
                tl::enums::User::User(ui) => (ui.id, ui.access_hash.unwrap_or(0)),
                tl::enums::User::Empty(e) => (e.id, 0),
            };
            let first = u.first_name().unwrap_or("").trim();
            let last = u.last_name().unwrap_or("").trim();
            let full = format!("{first} {last}").trim().to_string();
            let username = u.username().unwrap_or("").to_string();
            let phone = u.phone().unwrap_or("").to_string();
            let name = if !full.is_empty() {
                full
            } else if !username.is_empty() {
                format!("@{username}")
            } else {
                format!("User {uid}")
            };
            out.push(TelegramMember {
                user_id: uid,
                access_hash: ah,
                name,
                username,
                phone,
                role: role.to_string(),
            });
            if out.len() >= max_n {
                break;
            }
        }
        out.sort_by_key(|m| match m.role.as_str() {
            "creator" => 0,
            "admin" => 1,
            _ => 2,
        });
        Ok(out)
    }

    /// Rời khỏi Nhóm / Kênh hoặc xoá cuộc trò chuyện khỏi danh sách Telegram.
    pub async fn leave_or_delete_dialog(&self, peer_id: i64) -> Result<(), String> {
        let (client, _, _, _) = self.ensure_client().await?;
        let pref = self
            .peer_ref_from_dialog(peer_id)
            .ok_or_else(|| "Không tìm thấy hội thoại Telegram".to_string())?;
        client
            .delete_dialog(pref)
            .await
            .map_err(|e| format!("Không rời được nhóm/hội thoại: {e}"))?;
        self.db.delete_dialog_local(peer_id);
        Ok(())
    }

    /// Xoá lịch sử tin nhắn trên máy (giữ nguyên tin bị thu hồi/xoá từ xa).
    pub fn clear_chat_history_local(&self, peer_id: i64) {
        self.db.clear_peer_messages_local(peer_id);
    }

    /// Xuất toàn bộ lịch sử đã lưu của cuộc trò chuyện Telegram ra tệp văn bản `.txt`.
    pub fn export_chat_history_txt(&self, peer_id: i64, out_path: &Path) -> Result<usize, String> {
        let msgs = self.db.messages_for(peer_id, 5000);
        let mut buf = String::new();
        for m in &msgs {
            let who = if m.outgoing {
                "Bạn".to_string()
            } else if !m.sender_name.is_empty() {
                m.sender_name.clone()
            } else {
                format!("User {}", m.sender_id)
            };
            let body = if m.text.trim().is_empty() {
                format!("[{}]", m.msg_type)
            } else {
                m.text.clone()
            };
            buf.push_str(&format!("[{}] {}: {}\n", m.ts, who, body));
        }
        std::fs::write(out_path, buf).map_err(|e| format!("Không ghi được tệp lịch sử: {e}"))?;
        Ok(msgs.len())
    }

    /// Tham gia hoặc mở phòng Telegram từ `@username`, link `https://t.me/username`,
    /// hoặc link mời riêng tư `https://t.me/+hash` / `https://t.me/joinchat/hash`.
    pub async fn join_or_open_by_input(
        &self,
        raw_input: &str,
        auto_join: bool,
    ) -> Result<TelegramDialog, String> {
        let trimmed = raw_input.trim();
        if trimmed.is_empty() {
            return Err("Hãy nhập @username hoặc đường dẫn t.me/...".into());
        }
        let (client, session, _, _) = self.ensure_client().await?;

        // 1. Kiểm tra link mời riêng tư (`t.me/+xxxx` hoặc `t.me/joinchat/xxxx`)
        let invite_hash = extract_invite_hash(trimmed);
        if let Some(hash) = invite_hash {
            let res = client
                .invoke(&tl::functions::messages::ImportChatInvite { hash })
                .await
                .map_err(|e| format!("Không thể vào phòng qua link mời: {e}"))?;
            let _ = res;
            let dialogs = self.sync_dialogs(80).await?;
            session.persist_now();
            return dialogs
                .into_iter()
                .next()
                .ok_or_else(|| "Đã tham gia phòng — hãy chọn phòng trong danh sách".into());
        }

        // 2. Giải mã @username / t.me/username
        let uname = extract_telegram_username(trimmed)
            .ok_or_else(|| "Không nhận diện được @username hoặc liên kết Telegram hợp lệ".to_string())?;
        let peer = client
            .resolve_username(&uname)
            .await
            .map_err(|e| format!("Không tìm thấy @{uname}: {e}"))?
            .ok_or_else(|| format!("Không tồn tại tài khoản/nhóm/kênh @{uname}"))?;

        let pref = peer
            .to_ref()
            .await
            .map_err(|e| format!("Không lấy được tham chiếu cho @{uname}: {e}"))?
            .ok_or_else(|| format!("Không lấy được tham chiếu cho @{uname}"))?;
        let pid = pref.id.bare_id_unchecked();
        let existing = self.db.list_dialogs().into_iter().find(|d| d.peer_id == pid);

        let (kind, title, username, phone, is_verified, is_bot, is_group, is_channel) = match &peer {
            Peer::User(u) => (
                "user".to_string(),
                u.full_name(),
                u.username().unwrap_or("").to_string(),
                u.phone().unwrap_or("").to_string(),
                u.verified(),
                u.is_bot(),
                false,
                false,
            ),
            Peer::Group(g) => (
                match pref.id.kind() {
                    PeerKind::Channel => "channel",
                    _ => "group",
                }
                .to_string(),
                g.title().unwrap_or("Nhóm").to_string(),
                g.username().unwrap_or("").to_string(),
                String::new(),
                false,
                false,
                true,
                false,
            ),
            Peer::Channel(c) => (
                "channel".to_string(),
                c.title().to_string(),
                c.username().unwrap_or("").to_string(),
                String::new(),
                c.raw.verified,
                false,
                false,
                true,
            ),
            Peer::Community(cm) => (
                "channel".to_string(),
                cm.title().to_string(),
                uname.clone(),
                String::new(),
                false,
                false,
                true,
                false,
            ),
        };

        let mut is_left = existing.as_ref().map(|d| d.is_left).unwrap_or(is_group || is_channel);
        if (is_group || is_channel) && auto_join && pref.id.kind() == PeerKind::Channel {
            client
                .join_chat(pref)
                .await
                .map_err(|e| format!("Không thể vào phòng {title}: {e}"))?;
            is_left = false;
        }

        let dlg = TelegramDialog {
            peer_id: pid,
            peer_kind: kind,
            access_hash: pref.auth.hash(),
            title: if title.is_empty() {
                format!("@{uname}")
            } else {
                title
            },
            username,
            phone,
            is_saved_messages: false,
            is_verified,
            is_bot,
            is_group,
            is_channel,
            is_pinned: existing.as_ref().map(|d| d.is_pinned).unwrap_or(false),
            is_muted: existing.as_ref().map(|d| d.is_muted).unwrap_or(false),
            is_archived: false,
            unread_count: existing.as_ref().map(|d| d.unread_count).unwrap_or(0),
            unread_mentions: 0,
            last_msg_id: existing.as_ref().map(|d| d.last_msg_id).unwrap_or(0),
            last_text: existing.as_ref().map(|d| d.last_text.clone()).unwrap_or_default(),
            last_sender: existing.as_ref().map(|d| d.last_sender.clone()).unwrap_or_default(),
            last_ts: now_ms(),
            last_out: false,
            last_read_outbox_id: 0,
            members_count: 0,
            draft_text: String::new(),
            is_left,
            photo_id: existing.as_ref().map(|d| d.photo_id).unwrap_or(0),
            photo_dc_id: existing.as_ref().map(|d| d.photo_dc_id).unwrap_or(0),
            status_text: existing
                .as_ref()
                .map(|d| d.status_text.clone())
                .unwrap_or_default(),
        };
        self.db.upsert_dialogs(&[dlg.clone()]);
        session.persist_now();
        Ok(dlg)
    }

    /// Bấm nút "Vào phòng" trực tiếp cho Nhóm / Kênh đang mở xem trước trong khung chat.
    pub async fn join_dialog_by_peer(&self, peer_id: i64) -> Result<(), String> {
        let (client, session, _, _) = self.ensure_client().await?;
        let pref = self
            .peer_ref_from_dialog(peer_id)
            .ok_or_else(|| "Không tìm thấy phòng Telegram".to_string())?;
        if pref.id.kind() == PeerKind::Channel {
            client
                .join_chat(pref)
                .await
                .map_err(|e| format!("Không thể tham gia phòng: {e}"))?;
        }
        self.db.set_dialog_left(peer_id, false);
        session.persist_now();
        Ok(())
    }

    /// Lấy danh sách lệnh `/` thật của Bot hoặc các Bot trong Nhóm (`GetFullUser` / `GetFullChannel` / `GetFullChat`).
    pub async fn fetch_bot_commands(&self, peer_id: i64) -> Result<Vec<TelegramBotCommand>, String> {
        let (client, _, _, _) = self.ensure_client().await?;
        let pref = self
            .peer_ref_from_dialog(peer_id)
            .ok_or_else(|| "Không tìm thấy hội thoại Telegram".to_string())?;
        let mut cmds = Vec::new();

        match pref.id.kind() {
            PeerKind::User => {
                if let Ok(tl::enums::users::UserFull::Full(uf)) = client
                    .invoke(&tl::functions::users::GetFullUser { id: pref.into() })
                    .await
                {
                    let tl::enums::UserFull::Full(full) = uf.full_user;
                    if let Some(tl::enums::BotInfo::Info(bi)) = full.bot_info {
                        for c in bi.commands.unwrap_or_default() {
                            let tl::enums::BotCommand::Command(bc) = c;
                            cmds.push(TelegramBotCommand {
                                command: bc.command,
                                description: bc.description,
                            });
                        }
                    }
                }
            }
            PeerKind::Channel => {
                if let Ok(tl::enums::messages::ChatFull::Full(cf)) = client
                    .invoke(&tl::functions::channels::GetFullChannel {
                        channel: pref.into(),
                    })
                    .await
                {
                    if let tl::enums::ChatFull::ChannelFull(full) = cf.full_chat {
                        for bi_enum in full.bot_info {
                            let tl::enums::BotInfo::Info(bi) = bi_enum;
                            for c in bi.commands.unwrap_or_default() {
                                let tl::enums::BotCommand::Command(bc) = c;
                                if !cmds.iter().any(|x: &TelegramBotCommand| x.command == bc.command) {
                                    cmds.push(TelegramBotCommand {
                                        command: bc.command,
                                        description: bc.description,
                                    });
                                }
                            }
                        }
                    }
                }
            }
            PeerKind::Chat => {
                if let Ok(tl::enums::messages::ChatFull::Full(cf)) = client
                    .invoke(&tl::functions::messages::GetFullChat {
                        chat_id: pref.id.bare_id_unchecked(),
                    })
                    .await
                {
                    if let tl::enums::ChatFull::Full(full) = cf.full_chat {
                        for bi_enum in full.bot_info.unwrap_or_default() {
                            let tl::enums::BotInfo::Info(bi) = bi_enum;
                            for c in bi.commands.unwrap_or_default() {
                                let tl::enums::BotCommand::Command(bc) = c;
                                if !cmds.iter().any(|x: &TelegramBotCommand| x.command == bc.command) {
                                    cmds.push(TelegramBotCommand {
                                        command: bc.command,
                                        description: bc.description,
                                    });
                                }
                            }
                        }
                    }
                }
            }
        }
        Ok(cmds)
    }

    /// Bấm nút Inline Callback của Bot (`messages.getBotCallbackAnswer`).
    pub async fn press_callback_button(
        &self,
        peer_id: i64,
        msg_id: i32,
        data_b64: &str,
    ) -> Result<(Option<String>, Option<String>), String> {
        let (client, _, _, _) = self.ensure_client().await?;
        let pref = self
            .peer_ref_from_dialog(peer_id)
            .ok_or_else(|| "Không tìm thấy hội thoại Telegram".to_string())?;
        let data = base64::engine::general_purpose::STANDARD
            .decode(data_b64)
            .map_err(|e| format!("Dữ liệu nút callback không hợp lệ: {e}"))?;
        let tl::enums::messages::BotCallbackAnswer::Answer(ans) = client
            .invoke(&tl::functions::messages::GetBotCallbackAnswer {
                game: false,
                peer: pref.into(),
                msg_id,
                data: Some(data),
                password: None,
            })
            .await
            .map_err(|e| format!("Bot không phản hồi nút bấm: {e}"))?;
        Ok((ans.message, ans.url))
    }

    /// Đồng bộ bù im lặng khi mở DPChat (nối trực tiếp vào `SyncPlatform::Telegram`).
    pub async fn silent_startup_catchup(&self) -> Result<(i64, usize), String> {
        let _ = self.sync_folders().await;
        let dialogs = self.sync_dialogs(100).await?;
        let ts = now_ms();
        self.db.set_setting("last_auto_sync_ts", &ts.to_string());
        Ok((ts, dialogs.len()))
    }

    /// Đăng xuất khỏi Telegram, ngắt `SenderPool` và xoá sạch phiên + DB cục bộ.
    pub async fn logout(&self) {
        let mut guard = self.live.lock().await;
        if let Some(h) = guard.take() {
            let _ = h.client.sign_out().await;
            h.client.disconnect();
            h.runner_task.abort();
            h.updates_task.abort();
            h.session.clear_file();
        } else {
            let _ = std::fs::remove_file(self.session_file_path());
        }
        self.set_profile(None);
        self.db.clear_all();
    }
}

fn input_peer_bare_id(p: &tl::enums::InputPeer) -> Option<i64> {
    match p {
        tl::enums::InputPeer::User(u) => Some(u.user_id),
        tl::enums::InputPeer::Chat(c) => Some(c.chat_id),
        tl::enums::InputPeer::Channel(c) => Some(c.channel_id),
        tl::enums::InputPeer::UserFromMessage(u) => Some(u.user_id),
        tl::enums::InputPeer::ChannelFromMessage(c) => Some(c.channel_id),
        _ => None,
    }
}

fn extract_invite_hash(raw: &str) -> Option<String> {
    let s = raw.trim();
    if let Some(idx) = s.find("t.me/+") {
        let h: String = s[idx + 6..]
            .chars()
            .take_while(|c| c.is_ascii_alphanumeric() || *c == '_' || *c == '-')
            .collect();
        if !h.is_empty() {
            return Some(h);
        }
    }
    if let Some(idx) = s.find("joinchat/") {
        let h: String = s[idx + 9..]
            .chars()
            .take_while(|c| c.is_ascii_alphanumeric() || *c == '_' || *c == '-')
            .collect();
        if !h.is_empty() {
            return Some(h);
        }
    }
    None
}

fn extract_telegram_username(raw: &str) -> Option<String> {
    let mut s = raw.trim();
    for pref in [
        "https://t.me/",
        "http://t.me/",
        "https://telegram.me/",
        "http://telegram.me/",
        "t.me/",
        "telegram.me/",
        "@",
    ] {
        if let Some(rest) = s.strip_prefix(pref) {
            s = rest;
            break;
        }
    }
    let uname: String = s
        .chars()
        .take_while(|c| c.is_ascii_alphanumeric() || *c == '_')
        .collect();
    if uname.len() >= 3 {
        Some(uname)
    } else {
        None
    }
}

/// Cắt đoạn chuỗi theo UTF-16 offset & length chuẩn Telegram `MessageEntity`.
fn slice_utf16(text: &str, offset: i32, length: i32) -> String {
    if offset < 0 || length <= 0 {
        return String::new();
    }
    let units: Vec<u16> = text.encode_utf16().collect();
    let start = (offset as usize).min(units.len());
    let end = (start + length as usize).min(units.len());
    String::from_utf16_lossy(&units[start..end])
}

fn describe_service_action(
    sender_name: &str,
    sender_id: i64,
    action: &tl::enums::MessageAction,
) -> String {
    let who = if sender_name.trim().is_empty() {
        "Ai đó"
    } else {
        sender_name.trim()
    };
    match action {
        tl::enums::MessageAction::ChatCreate(c) => format!("{who} đã tạo nhóm «{}»", c.title),
        tl::enums::MessageAction::ChannelCreate(c) => format!("Kênh «{}» đã được tạo", c.title),
        tl::enums::MessageAction::ChatEditTitle(t) => {
            format!("{who} đã đổi tên nhóm thành «{}»", t.title)
        }
        tl::enums::MessageAction::ChatEditPhoto(_) => format!("{who} đã thay đổi ảnh đại diện nhóm"),
        tl::enums::MessageAction::ChatDeletePhoto => format!("{who} đã xoá ảnh đại diện nhóm"),
        tl::enums::MessageAction::ChatAddUser(u) => {
            if u.users.len() == 1 && u.users[0] == sender_id {
                format!("{who} đã tham gia nhóm")
            } else if u.users.len() <= 1 {
                format!("{who} đã thêm một thành viên vào nhóm")
            } else {
                format!("{who} đã thêm {} thành viên vào nhóm", u.users.len())
            }
        }
        tl::enums::MessageAction::ChatDeleteUser(u) => {
            if u.user_id == sender_id {
                format!("{who} đã rời khỏi nhóm")
            } else {
                format!("{who} đã mời một thành viên rời khỏi nhóm")
            }
        }
        tl::enums::MessageAction::ChatJoinedByLink(_) => {
            format!("{who} đã tham gia nhóm qua liên kết mời")
        }
        tl::enums::MessageAction::ChatJoinedByRequest => {
            format!("{who} đã được duyệt tham gia nhóm")
        }
        tl::enums::MessageAction::PinMessage => format!("{who} đã ghim một tin nhắn"),
        tl::enums::MessageAction::HistoryClear => "Lịch sử cuộc trò chuyện đã được xoá".into(),
        tl::enums::MessageAction::PhoneCall(pc) => match pc.duration {
            Some(d) if d > 0 => format!("Cuộc gọi thoại ({d} giây)"),
            _ => "Cuộc gọi thoại".into(),
        },
        tl::enums::MessageAction::GroupCall(gc) => match gc.duration {
            Some(d) if d > 0 => format!("Cuộc gọi nhóm đã kết thúc ({d} giây)"),
            _ => format!("{who} đã bắt đầu cuộc gọi nhóm"),
        },
        tl::enums::MessageAction::InviteToGroupCall(_) => {
            format!("{who} đã mời tham gia cuộc gọi nhóm")
        }
        tl::enums::MessageAction::GroupCallScheduled(_) => {
            format!("{who} đã lên lịch một cuộc gọi nhóm")
        }
        tl::enums::MessageAction::ScreenshotTaken => format!("{who} đã chụp ảnh màn hình"),
        tl::enums::MessageAction::ContactSignUp => format!("{who} vừa tham gia Telegram"),
        tl::enums::MessageAction::SetMessagesTtl(t) => {
            if t.period > 0 {
                format!("{who} đã bật tự động xoá tin nhắn ({}s)", t.period)
            } else {
                format!("{who} đã tắt tự động xoá tin nhắn")
            }
        }
        tl::enums::MessageAction::TopicCreate(t) => format!("{who} đã tạo chủ đề «{}»", t.title),
        tl::enums::MessageAction::TopicEdit(_) => format!("{who} đã chỉnh sửa chủ đề nhóm"),
        tl::enums::MessageAction::ChatMigrateTo(_)
        | tl::enums::MessageAction::ChannelMigrateFrom(_) => {
            "Nhóm đã được nâng cấp lên siêu nhóm".into()
        }
        tl::enums::MessageAction::BoostApply(b) => {
            format!("{who} đã tăng cường nhóm (x{})", b.boosts)
        }
        tl::enums::MessageAction::CustomAction(c) => c.message.clone(),
        tl::enums::MessageAction::Empty => "Thông báo hệ thống".into(),
        _ => format!("{who}: thông báo hệ thống"),
    }
}

fn extract_links_json(m: &grammers_client::message::Message) -> String {
    let tl::enums::Message::Message(raw) = &m.raw else {
        return String::new();
    };
    let Some(entities) = &raw.entities else {
        return String::new();
    };
    let mut links: Vec<TelegramLinkItem> = Vec::new();
    for ent in entities {
        match ent {
            tl::enums::MessageEntity::TextUrl(e) => {
                let lbl = slice_utf16(&raw.message, e.offset, e.length);
                let url = e.url.trim().to_string();
                if !url.is_empty() && !links.iter().any(|x| x.url == url) {
                    links.push(TelegramLinkItem {
                        label: if lbl.trim().is_empty() {
                            url.clone()
                        } else {
                            lbl.trim().to_string()
                        },
                        url,
                    });
                }
            }
            tl::enums::MessageEntity::Url(e) => {
                let raw_u = slice_utf16(&raw.message, e.offset, e.length).trim().to_string();
                if !raw_u.is_empty() {
                    let url = if raw_u.starts_with("http://") || raw_u.starts_with("https://") {
                        raw_u.clone()
                    } else {
                        format!("https://{raw_u}")
                    };
                    if !links.iter().any(|x| x.url == url) {
                        links.push(TelegramLinkItem { label: raw_u, url });
                    }
                }
            }
            _ => {}
        }
    }
    if links.is_empty() {
        String::new()
    } else {
        serde_json::to_string(&links).unwrap_or_default()
    }
}

fn extract_buttons_json(m: &grammers_client::message::Message) -> String {
    let Some(markup) = m.reply_markup() else {
        return String::new();
    };
    let mut rows_out: Vec<Vec<TelegramButtonItem>> = Vec::new();
    match markup {
        tl::enums::ReplyMarkup::ReplyInlineMarkup(im) => {
            for r in im.rows {
                let tl::enums::KeyboardInlineButtonRow::Row(row) = r;
                let mut cur_row = Vec::new();
                for btn_e in row.buttons {
                    let tl::enums::KeyboardInlineButton::Button(b) = btn_e;
                    let (kind, val) = match b.r#type {
                        tl::enums::InlineButtonType::Url(u) => ("url", u.url),
                        tl::enums::InlineButtonType::UrlAuth(u) => ("url", u.url),
                        tl::enums::InlineButtonType::WebView(w) => ("url", w.url),
                        tl::enums::InlineButtonType::Callback(c) => (
                            "callback",
                            base64::engine::general_purpose::STANDARD.encode(c.data),
                        ),
                        tl::enums::InlineButtonType::Copy(c) => ("copy", c.copy_text),
                        tl::enums::InlineButtonType::SwitchInline(s) => ("switch", s.query),
                        _ => ("reply", b.text.clone()),
                    };
                    cur_row.push(TelegramButtonItem {
                        text: b.text,
                        kind: kind.to_string(),
                        value: val,
                    });
                }
                if !cur_row.is_empty() {
                    rows_out.push(cur_row);
                }
            }
        }
        tl::enums::ReplyMarkup::ReplyKeyboardMarkup(km) => {
            for r in km.rows {
                let tl::enums::KeyboardButtonRow::Row(row) = r;
                let mut cur_row = Vec::new();
                for btn_e in row.buttons {
                    let tl::enums::KeyboardButton::Button(b) = btn_e;
                    cur_row.push(TelegramButtonItem {
                        text: b.text.clone(),
                        kind: "reply".into(),
                        value: b.text,
                    });
                }
                if !cur_row.is_empty() {
                    rows_out.push(cur_row);
                }
            }
        }
        _ => {}
    }
    if rows_out.is_empty() {
        String::new()
    } else {
        serde_json::to_string(&rows_out).unwrap_or_default()
    }
}

fn summarize_message_preview(m: &grammers_client::message::Message) -> String {
    if let tl::enums::Message::Service(svc) = &m.raw {
        let sender = m.sender();
        let sid = sender.as_ref().map(|p| p.id().bare_id_unchecked()).unwrap_or(0);
        let sname = sender
            .as_ref()
            .and_then(|p| p.name().map(str::to_string))
            .unwrap_or_default();
        return describe_service_action(&sname, sid, &svc.action);
    }
    let t = m.text().trim();
    if !t.is_empty() {
        return t.to_string();
    }
    if m.photo().is_some() {
        return "[Hình ảnh]".into();
    }
    if let Some(media) = m.media() {
        use grammers_client::media::Media;
        match media {
            Media::Photo(_) => "[Hình ảnh]".into(),
            Media::Sticker(_) => "[Nhãn dán]".into(),
            Media::Document(_) => "[Tệp / Video]".into(),
            Media::Contact(_) => "[Danh thiếp]".into(),
            Media::Poll(_) => "[Bình chọn]".into(),
            Media::Geo(_) | Media::GeoLive(_) | Media::Venue(_) => "[Vị trí]".into(),
            _ => "[Đa phương tiện]".into(),
        }
    } else {
        "[Tin nhắn hệ thống]".into()
    }
}

fn copy_or_convert_to_jpg(src: &Path, dst: &Path) -> Result<(), String> {
    if let Some(parent) = dst.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let bytes = std::fs::read(src).map_err(|e| format!("đọc ảnh: {e}"))?;
    if bytes.starts_with(&[0xFF, 0xD8, 0xFF]) {
        std::fs::write(dst, &bytes).map_err(|e| format!("ghi ảnh jpg: {e}"))?;
        return Ok(());
    }
    let img = image::load_from_memory(&bytes).map_err(|e| format!("giải mã ảnh: {e}"))?;
    img.to_rgb8()
        .save_with_format(dst, image::ImageFormat::Jpeg)
        .map_err(|e| format!("lưu ảnh jpg: {e}"))
}

fn copy_or_convert_to_png(src: &Path, dst: &Path) -> Result<(), String> {
    if let Some(parent) = dst.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let bytes = std::fs::read(src).map_err(|e| format!("đọc sticker: {e}"))?;
    if bytes.starts_with(&[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A]) {
        std::fs::write(dst, &bytes).map_err(|e| format!("ghi ảnh png: {e}"))?;
        return Ok(());
    }
    let img = image::load_from_memory(&bytes).map_err(|e| format!("giải mã sticker: {e}"))?;
    img.to_rgba8()
        .save_with_format(dst, image::ImageFormat::Png)
        .map_err(|e| format!("lưu ảnh png: {e}"))
}

fn extract_doc_filename(m: &grammers_client::message::Message) -> Option<String> {
    let tl::enums::Message::Message(raw) = &m.raw else {
        return None;
    };
    let Some(tl::enums::MessageMedia::Document(md)) = &raw.media else {
        return None;
    };
    let Some(tl::enums::Document::Document(doc)) = &md.document else {
        return None;
    };
    for attr in &doc.attributes {
        if let tl::enums::DocumentAttribute::Filename(f) = attr {
            return Some(f.file_name.clone());
        }
    }
    None
}

fn extract_doc_size(m: &grammers_client::message::Message) -> i64 {
    let tl::enums::Message::Message(raw) = &m.raw else {
        return 0;
    };
    let Some(tl::enums::MessageMedia::Document(md)) = &raw.media else {
        return 0;
    };
    let Some(tl::enums::Document::Document(doc)) = &md.document else {
        return 0;
    };
    doc.size
}

fn extract_reactions_summary(m: &grammers_client::message::Message) -> String {
    let tl::enums::Message::Message(raw) = &m.raw else {
        return String::new();
    };
    let Some(tl::enums::MessageReactions::Reactions(r)) = &raw.reactions else {
        return String::new();
    };
    let mut parts = Vec::new();
    for rc in &r.results {
        let tl::enums::ReactionCount::Count(c) = rc;
        if let tl::enums::Reaction::Emoji(em) = &c.reaction {
            if c.count > 1 {
                parts.push(format!("{} {}", em.emoticon, c.count));
            } else {
                parts.push(em.emoticon.clone());
            }
        }
    }
    parts.join(" · ")
}

fn convert_message(peer_id: i64, m: &grammers_client::message::Message) -> TelegramMessage {
    let sender = m.sender();
    let sender_id = sender
        .as_ref()
        .map(|p| p.id().bare_id_unchecked())
        .unwrap_or(0);
    let sender_name = sender
        .as_ref()
        .and_then(|p| p.name().map(str::to_string))
        .unwrap_or_default();
    if let tl::enums::Message::Service(svc) = &m.raw {
        let svc_text = describe_service_action(&sender_name, sender_id, &svc.action);
        return TelegramMessage {
            peer_id,
            msg_id: m.id(),
            sender_id,
            sender_name,
            outgoing: m.outgoing(),
            text: svc_text,
            msg_type: "service".to_string(),
            media_path: String::new(),
            file_name: String::new(),
            file_size: 0,
            grouped_id: 0,
            reply_to_id: 0,
            forward_from: String::new(),
            edited: false,
            pinned: false,
            ts: m.date().as_millisecond(),
            deleted_remote: false,
            trashed_local: false,
            orig_text: String::new(),
            reactions: String::new(),
            links_json: String::new(),
            buttons_json: String::new(),
            entities_json: String::new(),
        };
    }
    let file_name = extract_doc_filename(m).unwrap_or_default();
    let file_size = extract_doc_size(m);
    let reactions = extract_reactions_summary(m);
    let links_json = extract_links_json(m);
    let buttons_json = extract_buttons_json(m);
    let msg_type = if m.photo().is_some() {
        "photo"
    } else if let Some(media) = m.media() {
        use grammers_client::media::Media;
        match media {
            Media::Photo(_) => "photo",
            Media::Sticker(_) => "sticker",
            Media::Document(doc) => {
                let mime = doc.mime_type().unwrap_or("");
                if mime.starts_with("video/") {
                    "video"
                } else if mime.starts_with("audio/") || mime.contains("ogg") {
                    "voice"
                } else {
                    "document"
                }
            }
            _ => "text",
        }
    } else {
        "text"
    };
    let text = {
        let raw = m.text().trim();
        if !raw.is_empty() {
            raw.to_string()
        } else if !file_name.is_empty() {
            file_name.clone()
        } else {
            summarize_message_preview(m)
        }
    };
    let (grouped_id, reply_to_id, forward_from, edited, pinned) = match &m.raw {
        tl::enums::Message::Message(raw) => {
            let reply_id = raw.reply_to.as_ref().and_then(|r| match r {
                tl::enums::MessageReplyHeader::Header(h) => h.reply_to_msg_id,
                _ => None,
            });
            let fwd = raw
                .fwd_from
                .as_ref()
                .and_then(|f| match f {
                    tl::enums::MessageFwdHeader::Header(h) => h.from_name.clone(),
                })
                .unwrap_or_default();
            (
                raw.grouped_id.unwrap_or(0),
                reply_id.unwrap_or(0),
                fwd,
                raw.edit_date.is_some(),
                raw.pinned,
            )
        }
        _ => (0, 0, String::new(), false, false),
    };
    let entities_json = extract_entities_json(m, &text);
    TelegramMessage {
        peer_id,
        msg_id: m.id(),
        sender_id,
        sender_name,
        outgoing: m.outgoing(),
        text,
        msg_type: msg_type.to_string(),
        media_path: String::new(),
        file_name,
        file_size,
        grouped_id,
        reply_to_id,
        forward_from,
        edited,
        pinned,
        ts: m.date().as_millisecond(),
        deleted_remote: false,
        trashed_local: false,
        orig_text: String::new(),
        reactions,
        links_json,
        buttons_json,
        entities_json,
    }
}

/// Phân tích cú pháp định dạng nhanh khi gửi Telegram:
/// `**đậm**`, `__nghiêng__`, `~~gạch~~`, `||spoiler||`, `` `code` ``.
/// Trả về `(văn bản đã gỡ dấu, danh sách tl::enums::MessageEntity theo offset/length UTF-16 chuẩn MTProto)`.
pub fn parse_quick_formatting(raw: &str) -> (String, Vec<tl::enums::MessageEntity>) {
    let mut out = String::with_capacity(raw.len());
    let mut entities: Vec<tl::enums::MessageEntity> = Vec::new();
    let bytes = raw.as_bytes();
    let mut i = 0usize;
    let mut utf16_pos = 0i32;

    while i < bytes.len() {
        let rest = &raw[i..];
        let matched = if rest.starts_with("**") {
            Some(("**", "bold"))
        } else if rest.starts_with("__") {
            Some(("__", "italic"))
        } else if rest.starts_with("~~") {
            Some(("~~", "strike"))
        } else if rest.starts_with("||") {
            Some(("||", "spoiler"))
        } else if rest.starts_with('`') {
            Some(("`", "code"))
        } else {
            None
        };

        if let Some((delim, kind)) = matched {
            let dlen = delim.len();
            if let Some(close_rel) = rest[dlen..].find(delim) {
                let inner = &rest[dlen..dlen + close_rel];
                if !inner.is_empty() && !inner.contains('\n') {
                    let offset = utf16_pos;
                    let length = inner.encode_utf16().count() as i32;
                    out.push_str(inner);
                    utf16_pos += length;
                    let ent = match kind {
                        "bold" => tl::enums::MessageEntity::Bold(tl::types::MessageEntityBold {
                            offset,
                            length,
                        }),
                        "italic" => {
                            tl::enums::MessageEntity::Italic(tl::types::MessageEntityItalic {
                                offset,
                                length,
                            })
                        }
                        "strike" => {
                            tl::enums::MessageEntity::Strike(tl::types::MessageEntityStrike {
                                offset,
                                length,
                            })
                        }
                        "spoiler" => {
                            tl::enums::MessageEntity::Spoiler(tl::types::MessageEntitySpoiler {
                                offset,
                                length,
                            })
                        }
                        _ => tl::enums::MessageEntity::Code(tl::types::MessageEntityCode {
                            offset,
                            length,
                        }),
                    };
                    entities.push(ent);
                    i += dlen + close_rel + dlen;
                    continue;
                }
            }
        }

        if let Some(ch) = rest.chars().next() {
            out.push(ch);
            utf16_pos += ch.len_utf16() as i32;
            i += ch.len_utf8();
        } else {
            break;
        }
    }

    (out, entities)
}

/// Quy đổi `(offset, length)` UTF-16 (chuẩn MTProto) sang dải byte UTF-8 `(start, end)` an toàn trên `text`.
fn utf16_range_to_byte_range(text: &str, offset: i32, length: i32) -> Option<(usize, usize)> {
    if offset < 0 || length <= 0 {
        return None;
    }
    let target_start = offset as usize;
    let target_end = target_start.saturating_add(length as usize);
    let mut u16_cur = 0usize;
    let mut byte_start: Option<usize> = None;
    let mut byte_end: Option<usize> = None;
    for (bi, ch) in text.char_indices() {
        if u16_cur == target_start && byte_start.is_none() {
            byte_start = Some(bi);
        }
        let next_u16 = u16_cur + ch.len_utf16();
        if byte_start.is_none() && target_start > u16_cur && target_start < next_u16 {
            byte_start = Some(bi);
        }
        u16_cur = next_u16;
        if u16_cur >= target_end {
            byte_end = Some(bi + ch.len_utf8());
            break;
        }
    }
    let s = byte_start?;
    let e = byte_end.unwrap_or(text.len());
    if s < e && e <= text.len() && text.is_char_boundary(s) && text.is_char_boundary(e) {
        Some((s, e))
    } else {
        None
    }
}

fn extract_entities_json(m: &grammers_client::message::Message, display_text: &str) -> String {
    let tl::enums::Message::Message(raw) = &m.raw else {
        return String::new();
    };
    let Some(entities) = &raw.entities else {
        return String::new();
    };
    if raw.message.is_empty() || display_text.is_empty() {
        return String::new();
    }
    let trimmed_start = raw.message.trim_start();
    let lead_bytes = raw.message.len().saturating_sub(trimmed_start.len());
    let lead_utf16 = raw.message[..lead_bytes].encode_utf16().count() as i32;
    let mut out: Vec<TelegramTextEntity> = Vec::new();
    for ent in entities {
        let (kind, off, len) = match ent {
            tl::enums::MessageEntity::Bold(e) => ("bold", e.offset, e.length),
            tl::enums::MessageEntity::Italic(e) => ("italic", e.offset, e.length),
            tl::enums::MessageEntity::Strike(e) => ("strike", e.offset, e.length),
            tl::enums::MessageEntity::Underline(e) => ("underline", e.offset, e.length),
            tl::enums::MessageEntity::Code(e) => ("code", e.offset, e.length),
            tl::enums::MessageEntity::Pre(e) => ("pre", e.offset, e.length),
            tl::enums::MessageEntity::Spoiler(e) => ("spoiler", e.offset, e.length),
            tl::enums::MessageEntity::Blockquote(e) => ("blockquote", e.offset, e.length),
            _ => continue,
        };
        let adj_off = off - lead_utf16;
        if let Some((start, end)) = utf16_range_to_byte_range(display_text, adj_off, len) {
            out.push(TelegramTextEntity {
                kind: kind.to_string(),
                start,
                end,
            });
        }
    }
    if out.is_empty() {
        String::new()
    } else {
        out.sort_by_key(|e| (e.start, std::cmp::Reverse(e.end)));
        serde_json::to_string(&out).unwrap_or_default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn qr_png_renderer_produces_valid_png_b64() {
        let b64 = render_qr_png_b64("tg://login?token=ABCDEF123456").unwrap();
        let bytes = base64::engine::general_purpose::STANDARD
            .decode(b64)
            .unwrap();
        assert_eq!(&bytes[..8], b"\x89PNG\r\n\x1a\n");
    }

    #[test]
    fn quick_formatting_parses_bold_italic_strike_code_and_spoiler_with_unicode() {
        let (plain, ents) =
            parse_quick_formatting("Chào 🎉 **Phong** __nhé__ ~~cũ~~ `code` ||bí mật||!");
        assert_eq!(plain, "Chào 🎉 Phong nhé cũ code bí mật!");
        assert_eq!(ents.len(), 5);
        // "Chào " = 5 UTF-16, "🎉" = 2 UTF-16, " " = 1 UTF-16 -> "Phong" bắt đầu tại UTF-16 offset 8
        match &ents[0] {
            tl::enums::MessageEntity::Bold(b) => {
                assert_eq!(b.offset, 8);
                assert_eq!(b.length, 5);
            }
            other => panic!("kỳ vọng Bold, nhận {other:?}"),
        }
        assert!(matches!(ents[1], tl::enums::MessageEntity::Italic(_)));
        assert!(matches!(ents[2], tl::enums::MessageEntity::Strike(_)));
        assert!(matches!(ents[3], tl::enums::MessageEntity::Code(_)));
        match &ents[4] {
            tl::enums::MessageEntity::Spoiler(s) => {
                let (bs, be) = utf16_range_to_byte_range(&plain, s.offset, s.length).unwrap();
                assert_eq!(&plain[bs..be], "bí mật");
            }
            other => panic!("kỳ vọng Spoiler, nhận {other:?}"),
        }
    }

    #[test]
    fn nuc_api_sync_respects_custom_and_allows_force_override() {
        let dir = std::env::temp_dir().join(format!("dpchat_tg_nuc_sync_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let core = TelegramCore::open(&dir).unwrap();

        // 1. Khi chưa có tệp cục bộ: NUC có cặp mới (khác nhúng mặc định) -> lưu với source="nuc"
        let updated1 = core
            .save_api_config_from_nuc(777888, "aaaaaaaaaaaaaaaa1111111111111111", false)
            .unwrap();
        assert!(updated1);
        assert_eq!(core.api_source(), Some(TelegramApiSource::Nuc));
        assert_eq!(core.api_config().unwrap().api_id, 777888);

        // 2. Đồng bộ lại đúng cặp cũ -> không ghi đè dư thừa (false)
        let updated_same = core
            .save_api_config_from_nuc(777888, "aaaaaaaaaaaaaaaa1111111111111111", false)
            .unwrap();
        assert!(!updated_same);

        // 3. Người dùng nhập API riêng (Custom) -> đồng bộ ngầm (force=false) KHÔNG được ghi đè
        core.save_api_config(999111, "bbbbbbbbbbbbbbbb2222222222222222")
            .unwrap();
        assert_eq!(core.api_source(), Some(TelegramApiSource::Custom));
        let ignored = core
            .save_api_config_from_nuc(777888, "aaaaaaaaaaaaaaaa1111111111111111", false)
            .unwrap();
        assert!(!ignored);
        assert_eq!(core.api_config().unwrap().api_id, 999111);

        // 4. Người dùng chủ động bấm "Đồng bộ từ NUC" (force=true) -> cho phép ghi đè về NUC
        let forced = core
            .save_api_config_from_nuc(777888, "aaaaaaaaaaaaaaaa1111111111111111", true)
            .unwrap();
        assert!(forced);
        assert_eq!(core.api_source(), Some(TelegramApiSource::Nuc));
        assert_eq!(core.api_config().unwrap().api_id, 777888);

        // 5. Khôi phục về mặc định -> xoá tệp cục bộ
        let _ = core.reset_api_to_default().unwrap();
        assert!(TelegramApiConfig::load_local(&dir).is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
