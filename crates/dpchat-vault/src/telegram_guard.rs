//! Telegram Anti-Delete 24/7 Guard cho `dpchat-vault` trên Intel NUC:
//! - Chạy song song như thiết bị máy tính phụ độc lập (Telegram cho phép nhiều phiên MTProto đồng thời,
//!   KHÔNG đá phiên PC Windows hay điện thoại).
//! - Chế độ chỉ-đọc (không gọi `mark_dialog_read`, giữ nguyên chấm đỏ chưa đọc trên PC & điện thoại).
//! - Lắng nghe realtime mọi tin nhắn mới (tự tải sẵn ảnh `.jpg` vào `media-cache/`), tin chỉnh sửa
//!   (`MessageEdited` — bảo toàn nội dung gốc `orig_text`) và tin bị xoá từ xa (`MessagesDeleted`).
//! - Tự động dọn tin nhắn thường cũ hơn 14 ngày nhưng giữ 100% tin bị xoá / bị chỉnh sửa.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde::Serialize;
use serde_json::{json, Value};
use telegram_app::{TelegramCore, TelegramQrStep, TelegramRealtimeEvent};

#[derive(Clone, Debug, Default, Serialize)]
pub struct TgVaultQrState {
    pub status: String, // "idle" | "qr" | "2fa" | "logged_in" | "error"
    pub qr_png_b64: String,
    pub hint: String,
    pub message: String,
}

#[derive(Clone, Debug, Default, Serialize)]
pub struct TgVaultStatus {
    pub ready: bool,
    pub api_configured: bool,
    pub api_id: i32,
    pub logged_in: bool,
    pub name: String,
    pub username: String,
    pub user_id: i64,
    pub dialogs_count: usize,
    pub deleted_count: i64,
    pub qr: TgVaultQrState,
    pub last_error: String,
}

pub struct TelegramGuard {
    pub core: Arc<TelegramCore>,
    qr: Mutex<TgVaultQrState>,
    qr_gen: AtomicU64,
    last_error: Mutex<String>,
}

fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

impl TelegramGuard {
    pub fn open(data_dir: &Path) -> Result<Arc<Self>, String> {
        let core = Arc::new(TelegramCore::open(data_dir)?);
        Ok(Arc::new(Self {
            core,
            qr: Mutex::new(TgVaultQrState {
                status: "idle".into(),
                ..Default::default()
            }),
            qr_gen: AtomicU64::new(0),
            last_error: Mutex::new(String::new()),
        }))
    }

    pub async fn restore_on_boot(&self) {
        if self.core.api_config().is_none() {
            eprintln!("[dpchat-vault] Telegram: chưa cấu hình API_ID/API_HASH (sẵn sàng nhận từ DPChat PC).");
            return;
        }
        if let Some(prof) = self.core.restore_and_verify_session().await {
            eprintln!(
                "[dpchat-vault] Đã khôi phục phiên Telegram 24/7: {} (uid={}, deleted_saved={})",
                prof.display_name(),
                prof.user_id,
                self.core.db.deleted_count()
            );
        } else {
            eprintln!("[dpchat-vault] Chưa có phiên Telegram trên NUC — sẵn sàng chờ quét QR qua API.");
        }
    }

    fn set_qr(&self, status: &str, qr_png_b64: String, hint: String, message: String) {
        if let Ok(mut g) = self.qr.lock() {
            g.status = status.to_string();
            g.qr_png_b64 = qr_png_b64;
            g.hint = hint;
            g.message = message;
        }
    }

    fn set_error(&self, err: impl Into<String>) {
        if let Ok(mut g) = self.last_error.lock() {
            *g = err.into();
        }
    }

    pub fn snapshot_qr(&self) -> TgVaultQrState {
        self.qr
            .lock()
            .map(|g| g.clone())
            .unwrap_or_else(|_| TgVaultQrState {
                status: "idle".into(),
                ..Default::default()
            })
    }

    pub fn save_api_config(&self, api_id: i32, api_hash: &str) -> Result<(), String> {
        self.core.save_api_config(api_id, api_hash)?;
        self.set_error("");
        Ok(())
    }

    pub fn cancel_qr_login(&self) {
        self.qr_gen.fetch_add(1, Ordering::AcqRel);
        self.set_qr(
            "idle",
            String::new(),
            String::new(),
            "Đã huỷ phiên QR Telegram trên NUC.".into(),
        );
    }

    /// Khởi tạo vòng đăng nhập QR Telegram trên NUC (tự xoay mã QR cho tới khi quét xong hoặc cần 2FA).
    pub fn start_qr_login(self: &Arc<Self>) {
        let gen = self.qr_gen.fetch_add(1, Ordering::AcqRel) + 1;
        self.set_qr(
            "qr",
            String::new(),
            String::new(),
            "Đang tạo mã QR Telegram trên máy chủ Intel NUC…".into(),
        );
        let guard = self.clone();
        tokio::spawn(async move {
            for _ in 0..80 {
                if guard.qr_gen.load(Ordering::Acquire) != gen {
                    return;
                }
                match guard.core.poll_qr_login().await {
                    Ok(TelegramQrStep::Waiting { qr_png_b64, .. }) => {
                        if guard.qr_gen.load(Ordering::Acquire) != gen {
                            return;
                        }
                        guard.set_qr(
                            "qr",
                            qr_png_b64,
                            String::new(),
                            "Mở Telegram điện thoại → Cài đặt → Thiết bị → Liên kết thiết bị máy tính để quét mã QR này cho Trạm NUC 24/7.".into(),
                        );
                    }
                    Ok(TelegramQrStep::PasswordRequired { hint }) => {
                        if guard.qr_gen.load(Ordering::Acquire) != gen {
                            return;
                        }
                        guard.set_qr(
                            "2fa",
                            String::new(),
                            hint.clone(),
                            if hint.is_empty() {
                                "Tài khoản bật 2FA — nhập mật khẩu đám mây Telegram để hoàn tất trên NUC.".into()
                            } else {
                                format!("Nhập mật khẩu 2FA đám mây (gợi ý: {hint}) để hoàn tất trên NUC.")
                            },
                        );
                        return;
                    }
                    Ok(TelegramQrStep::Authorized(prof)) => {
                        let _ = guard.core.sync_dialogs(80).await;
                        if guard.qr_gen.load(Ordering::Acquire) == gen {
                            guard.set_error("");
                            guard.set_qr(
                                "logged_in",
                                String::new(),
                                String::new(),
                                format!(
                                    "Đã kích hoạt Trạm NUC 24/7 cho Telegram ({})!",
                                    prof.display_name()
                                ),
                            );
                        }
                        return;
                    }
                    Err(e) => {
                        if guard.qr_gen.load(Ordering::Acquire) == gen {
                            guard.set_error(e.clone());
                            guard.set_qr(
                                "error",
                                String::new(),
                                String::new(),
                                format!("Lỗi đăng nhập QR Telegram trên NUC: {e}"),
                            );
                        }
                        return;
                    }
                }
                tokio::time::sleep(Duration::from_millis(2500)).await;
            }
            if guard.qr_gen.load(Ordering::Acquire) == gen {
                guard.set_qr(
                    "idle",
                    String::new(),
                    String::new(),
                    "Phiên QR Telegram đã hết thời gian chờ — bấm Kết nối lại khi cần.".into(),
                );
            }
        });
    }

    pub async fn submit_2fa(&self, password: &str) -> Result<String, String> {
        let prof = self.core.submit_2fa_password(password).await?;
        let _ = self.core.sync_dialogs(80).await;
        self.set_error("");
        let msg = format!(
            "Đã kích hoạt Trạm NUC 24/7 cho Telegram ({})!",
            prof.display_name()
        );
        self.set_qr("logged_in", String::new(), String::new(), msg.clone());
        Ok(msg)
    }

    pub async fn send_text(&self, peer_id: i64, text: &str) -> Result<(), String> {
        self.core
            .send_text_message(peer_id, text, None)
            .await
            .map(|_| ())
    }

    pub async fn logout(&self) {
        self.qr_gen.fetch_add(1, Ordering::AcqRel);
        self.core.logout().await;
        self.set_qr(
            "idle",
            String::new(),
            String::new(),
            "Đã ngắt phiên Telegram trên NUC (kho tin bị xoá đã lưu vẫn được giữ nguyên).".into(),
        );
    }

    pub fn status(&self) -> TgVaultStatus {
        let api_cfg = self.core.api_config();
        let prof = self.core.current_profile();
        let last_err = self.last_error.lock().map(|g| g.clone()).unwrap_or_default();
        TgVaultStatus {
            ready: true,
            api_configured: api_cfg.is_some(),
            api_id: api_cfg.as_ref().map(|c| c.api_id).unwrap_or(0),
            logged_in: prof.is_some(),
            name: prof.as_ref().map(|p| p.display_name()).unwrap_or_default(),
            username: prof.as_ref().map(|p| p.username.clone()).unwrap_or_default(),
            user_id: prof.as_ref().map(|p| p.user_id).unwrap_or(0),
            dialogs_count: self.core.db.list_dialogs().len(),
            deleted_count: self.core.db.deleted_count(),
            qr: self.snapshot_qr(),
            last_error: last_err,
        }
    }

    pub fn list_deleted_json(&self, since_ts: i64, limit: usize) -> Vec<Value> {
        let dialog_names: HashMap<i64, String> = self
            .core
            .db
            .list_dialogs()
            .into_iter()
            .map(|d| (d.peer_id, d.title))
            .collect();
        let items = self.core.db.list_deleted_since(since_ts, limit);
        items
            .into_iter()
            .map(|m| {
                let has_img = self.cached_photo_path(m.peer_id, m.msg_id).is_some();
                let chat_name = dialog_names.get(&m.peer_id).cloned().unwrap_or_default();
                json!({
                    "msg": m,
                    "chat_name": chat_name,
                    "has_cached_image": has_img,
                })
            })
            .collect()
    }

    pub fn cached_photo_path(&self, peer_id: i64, msg_id: i32) -> Option<PathBuf> {
        let p = self.core.media_file_path(peer_id, msg_id, "jpg");
        if p.is_file() {
            return Some(p);
        }
        None
    }

    /// Vòng trực chiến 24/7 chỉ-đọc cho Telegram trên NUC:
    /// - Duy trì đồng bộ hội thoại (15 phút/lần) để có tên phòng đầy đủ.
    /// - Lắng nghe luồng sự kiện realtime từ `TelegramCore` (tự lưu tin mới, ảnh `.jpg`, tin sửa, tin bị xoá).
    /// - Dọn tin thường cũ hơn 14 ngày (6 giờ/lần), giữ nguyên 100% tin bị xoá/sửa.
    pub async fn run_worker(self: Arc<Self>) {
        let mut rx = self.core.subscribe_events();
        let mut last_dlg_sync = Instant::now() - Duration::from_secs(3600);
        let mut last_prune = Instant::now();
        loop {
            if self.core.current_profile().is_none() {
                tokio::time::sleep(Duration::from_secs(3)).await;
                continue;
            }
            if last_dlg_sync.elapsed() >= Duration::from_secs(900) {
                let _ = self.core.sync_dialogs(80).await;
                last_dlg_sync = Instant::now();
            }
            if last_prune.elapsed() >= Duration::from_secs(6 * 3600) {
                let cutoff = now_ms() - 14 * 24 * 3600 * 1000;
                let pruned = self.core.db.prune_non_deleted_before(cutoff);
                if pruned > 0 {
                    eprintln!("[dpchat-vault] Telegram: đã dọn {pruned} tin thường cũ >14 ngày (giữ 100% tin bị xoá/sửa).");
                }
                last_prune = Instant::now();
            }

            match tokio::time::timeout(Duration::from_secs(30), rx.recv()).await {
                Ok(Ok(TelegramRealtimeEvent::MessagesDeleted { channel_id, msg_ids })) => {
                    eprintln!(
                        "[dpchat-vault] Telegram: đã bảo toàn {} tin bị xoá từ xa (channel={channel_id:?}).",
                        msg_ids.len()
                    );
                }
                Ok(Ok(TelegramRealtimeEvent::MessageEdited(m))) => {
                    eprintln!(
                        "[dpchat-vault] Telegram: đã bảo toàn bản gốc tin #{} bị chỉnh sửa (peer={}).",
                        m.msg_id, m.peer_id
                    );
                }
                Ok(Ok(TelegramRealtimeEvent::NewMessage(_)))
                | Ok(Ok(TelegramRealtimeEvent::UserTyping { .. }))
                | Ok(Ok(TelegramRealtimeEvent::UserStatus { .. })) => {}
                Ok(Err(tokio::sync::broadcast::error::RecvError::Lagged(_))) => {}
                Ok(Err(tokio::sync::broadcast::error::RecvError::Closed)) => {
                    rx = self.core.subscribe_events();
                    tokio::time::sleep(Duration::from_secs(2)).await;
                }
                Err(_) => {}
            }
        }
    }
}
