//! Zalo 24/7 Auto-Handover Guard trên Intel NUC (`dpchat-vault`):
//! - Tuyệt đối KHÔNG mở WebSocket Zalo khi PC đang trực tuyến (`Standby`).
//! - Khi PC thoát hẳn (`handover-to-nuc`) hoặc mất nhịp tim > 45 giây (tắt máy/mất điện),
//!   NUC tự động tiếp quản ca gác ở chế độ **Chỉ-đọc 100%** (không bao giờ gửi `seen`/`delivered`).
//! - Lưu tin nhắn chữ + tải sẵn bản sao ảnh `.jpg` vào `zalo_vault.db`; khi nhận `chat.undo`
//!   lập tức đánh dấu `recalled = 1` và bảo toàn nguyên vẹn nội dung gốc để PC kéo về Tab 4.
//! - Ngay khi PC mở lại (`handover-to-pc` hoặc `heartbeat`), NUC ngắt WebSocket Zalo tức thì
//!   và xác nhận socket đã đóng hẳn trước khi trả phản hồi cho PC → không bao giờ đá phiên.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use aes_gcm::aead::generic_array::GenericArray;
use aes_gcm::aead::{Aead, KeyInit};
use aes_gcm::Aes256Gcm;
use base64::Engine as _;
use rand::RngCore;
use rusqlite::{params, Connection};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use tokio::sync::Notify;
use zalo_core::context::{PC_API_TYPE, PC_API_VERSION, PC_USER_AGENT};
use zalo_core::ws::{WsConnection, WsPoll};

/// Thời gian tối đa không nhận được nhịp tim PC trước khi NUC tự động nhận ca gác (mất điện / tắt ngang).
const PC_HEARTBEAT_TIMEOUT_SECS: u64 = 45;
/// Nhịp gửi keepalive ứng dụng Zalo (`cmd=2, sub=1`).
const ZALO_HEARTBEAT_SECS: u64 = 90;
/// Nếu im lặng hoàn toàn > 75s -> coi như socket treo, nối lại (khi vẫn đang ở chế độ Guarding).
const WS_DEAD_TIMEOUT_SECS: u64 = 75;
const WS_PING_IDLE_SECS: u64 = 30;
const SESSION_EXPIRED_CODE: i64 = 600;
const MAX_CACHED_IMAGE_BYTES: usize = 15 * 1024 * 1024;

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ZaloVaultSession {
    pub uid: String,
    pub cookies: String,
    pub zpw_ws: Vec<String>,
    #[serde(default)]
    pub user_agent: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ZaloVaultRecalledItem {
    pub msg_id: String,
    pub cli_msg_id: String,
    pub thread_id: String,
    pub is_group: bool,
    pub mine: bool,
    pub sender: String,
    pub sender_uid: String,
    pub orig_text: String,
    pub orig_type: String,
    pub orig_content: String,
    pub ts: i64,
    pub recalled_ts: i64,
    pub has_cached_image: bool,
}

#[derive(Clone, Debug, Default, Serialize)]
pub struct ZaloGuardStatus {
    pub mode: String, // "disabled" | "standby" | "guarding" | "expired"
    pub uid: String,
    pub has_session: bool,
    pub ws_connected: bool,
    pub recalled_count: i64,
    pub cached_count: i64,
    pub last_error: String,
}

fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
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

fn derive_session_key_with_domain(domain: &[u8], api_token: &str) -> [u8; 32] {
    let mut hasher = Sha256::new();
    hasher.update(domain);
    hasher.update(api_token.trim().as_bytes());
    let out = hasher.finalize();
    let mut key = [0u8; 32];
    key.copy_from_slice(&out[..32]);
    key
}

fn derive_session_key(api_token: &str) -> [u8; 32] {
    derive_session_key_with_domain(b"dpchat-vault-zalo-v1:", api_token)
}

/// Mã hoá AES-256-GCM gói phiên Zalo để truyền từ PC sang NUC và lưu an toàn trên đĩa.
pub fn encrypt_zalo_session(
    api_token: &str,
    session: &ZaloVaultSession,
) -> Result<String, String> {
    let key = derive_session_key(api_token);
    let cipher = Aes256Gcm::new(GenericArray::from_slice(&key));
    let mut nonce = [0u8; 12];
    rand::thread_rng().fill_bytes(&mut nonce);
    let pt = serde_json::to_vec(session).map_err(|e| format!("serialize zalo session: {e}"))?;
    let ct = cipher
        .encrypt(GenericArray::from_slice(&nonce), pt.as_ref())
        .map_err(|_| "encrypt zalo session failed".to_string())?;
    let mut out = Vec::with_capacity(12 + ct.len());
    out.extend_from_slice(&nonce);
    out.extend_from_slice(&ct);
    Ok(base64::engine::general_purpose::STANDARD.encode(out))
}

/// Giải mã gói phiên Zalo đã mã hoá bằng `VAULT_API_TOKEN`.
pub fn decrypt_zalo_session(api_token: &str, b64: &str) -> Result<ZaloVaultSession, String> {
    let raw = base64::engine::general_purpose::STANDARD
        .decode(b64.trim())
        .map_err(|e| format!("decode base64 zalo session: {e}"))?;
    if raw.len() < 13 {
        return Err("gói phiên Zalo mã hoá quá ngắn".into());
    }
    let key = derive_session_key(api_token);
    let cipher = Aes256Gcm::new(GenericArray::from_slice(&key));
    let pt = match cipher.decrypt(GenericArray::from_slice(&raw[..12]), &raw[12..]) {
        Ok(pt) => pt,
        Err(_) => {
            // Tương thích ngược với tệp phiên `vault_session.enc` đã mã hoá từ bản `dpzalo-vault` cũ.
            let legacy_key = derive_session_key_with_domain(b"dpzalo-vault-zalo-v1:", api_token);
            let legacy_cipher = Aes256Gcm::new(GenericArray::from_slice(&legacy_key));
            legacy_cipher
                .decrypt(GenericArray::from_slice(&raw[..12]), &raw[12..])
                .map_err(|_| {
                    "giải mã gói phiên Zalo thất bại (sai khoá hoặc dữ liệu lỗi)".to_string()
                })?
        }
    };
    let sess: ZaloVaultSession =
        serde_json::from_slice(&pt).map_err(|e| format!("JSON phiên Zalo không hợp lệ: {e}"))?;
    if sess.uid.trim().is_empty() || sess.cookies.trim().is_empty() || sess.zpw_ws.is_empty() {
        return Err("thiếu uid / cookies / zpw_ws trong phiên Zalo".into());
    }
    Ok(sess)
}

pub struct ZaloVaultDb {
    conn: Mutex<Connection>,
    pub zalo_dir: PathBuf,
}

impl ZaloVaultDb {
    pub fn open(data_dir: &Path) -> Result<Self, String> {
        let zalo_dir = data_dir.join("platforms").join("zalo");
        std::fs::create_dir_all(zalo_dir.join("media-cache"))
            .map_err(|e| format!("tạo thư mục zalo vault: {e}"))?;
        let db_path = zalo_dir.join("zalo_vault.db");
        let conn = Connection::open(&db_path)
            .map_err(|e| format!("mở {}: {e}", db_path.display()))?;
        conn.execute_batch(
            "PRAGMA journal_mode=WAL;
             PRAGMA synchronous=NORMAL;
             CREATE TABLE IF NOT EXISTS zalo_vault_messages (
                 msg_id TEXT PRIMARY KEY,
                 cli_msg_id TEXT NOT NULL DEFAULT '',
                 thread_id TEXT NOT NULL,
                 is_group INTEGER NOT NULL DEFAULT 0,
                 mine INTEGER NOT NULL DEFAULT 0,
                 sender TEXT NOT NULL DEFAULT '',
                 sender_uid TEXT NOT NULL DEFAULT '',
                 text TEXT NOT NULL DEFAULT '',
                 msg_type TEXT NOT NULL DEFAULT 'webchat',
                 content TEXT NOT NULL DEFAULT '',
                 ts INTEGER NOT NULL DEFAULT 0,
                 recalled INTEGER NOT NULL DEFAULT 0,
                 recalled_ts INTEGER NOT NULL DEFAULT 0,
                 has_image INTEGER NOT NULL DEFAULT 0
             );
             CREATE INDEX IF NOT EXISTS idx_zvm_cli ON zalo_vault_messages(cli_msg_id);
             CREATE INDEX IF NOT EXISTS idx_zvm_recalled ON zalo_vault_messages(recalled, recalled_ts DESC);
             CREATE INDEX IF NOT EXISTS idx_zvm_ts ON zalo_vault_messages(ts);",
        )
        .map_err(|e| format!("khởi tạo bảng zalo_vault.db: {e}"))?;
        Ok(Self {
            conn: Mutex::new(conn),
            zalo_dir,
        })
    }

    pub fn media_path_for(&self, id: &str) -> PathBuf {
        let clean = sanitize_id(id);
        self.zalo_dir
            .join("media-cache")
            .join(format!("img_{clean}.jpg"))
    }

    pub fn save_incoming(
        &self,
        msg_id: &str,
        cli_msg_id: &str,
        thread_id: &str,
        is_group: bool,
        mine: bool,
        sender: &str,
        sender_uid: &str,
        text: &str,
        msg_type: &str,
        content: &str,
        ts: i64,
    ) {
        let key = if !msg_id.trim().is_empty() && msg_id.trim() != "0" {
            msg_id.trim().to_string()
        } else if !cli_msg_id.trim().is_empty() && cli_msg_id.trim() != "0" {
            cli_msg_id.trim().to_string()
        } else {
            return;
        };
        let Ok(c) = self.conn.lock() else { return };
        let _ = c.execute(
            "INSERT INTO zalo_vault_messages (
                msg_id, cli_msg_id, thread_id, is_group, mine, sender, sender_uid,
                text, msg_type, content, ts, recalled, recalled_ts, has_image
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, 0, 0, 0)
             ON CONFLICT(msg_id) DO UPDATE SET
                cli_msg_id = CASE WHEN excluded.cli_msg_id != '' THEN excluded.cli_msg_id ELSE zalo_vault_messages.cli_msg_id END,
                sender = CASE WHEN excluded.sender != '' THEN excluded.sender ELSE zalo_vault_messages.sender END,
                text = CASE WHEN zalo_vault_messages.recalled = 0 AND excluded.text != '' THEN excluded.text ELSE zalo_vault_messages.text END,
                msg_type = CASE WHEN zalo_vault_messages.recalled = 0 AND excluded.msg_type != '' THEN excluded.msg_type ELSE zalo_vault_messages.msg_type END,
                content = CASE WHEN zalo_vault_messages.recalled = 0 AND excluded.content != '' THEN excluded.content ELSE zalo_vault_messages.content END",
            params![
                key,
                cli_msg_id.trim(),
                thread_id.trim(),
                if is_group { 1i64 } else { 0i64 },
                if mine { 1i64 } else { 0i64 },
                sender,
                sender_uid,
                text,
                msg_type,
                content,
                ts,
            ],
        );
    }

    pub fn mark_has_image(&self, id: &str) {
        let k = id.trim();
        if k.is_empty() {
            return;
        }
        let Ok(c) = self.conn.lock() else { return };
        let _ = c.execute(
            "UPDATE zalo_vault_messages SET has_image = 1 WHERE msg_id = ?1 OR cli_msg_id = ?1",
            params![k],
        );
    }

    /// Đánh dấu tin đã lưu là bị thu hồi (giữ nguyên toàn bộ `text`, `msg_type`, `content` gốc).
    /// Nếu tin gốc chưa có trong DB NUC thì vẫn ghi nhận bản ghi thu hồi để báo lại PC.
    pub fn mark_recalled(
        &self,
        ids: &[String],
        thread_id: &str,
        is_group: bool,
        mine: bool,
        sender: &str,
        sender_uid: &str,
        ts: i64,
    ) -> usize {
        if ids.is_empty() {
            return 0;
        }
        let Ok(c) = self.conn.lock() else { return 0 };
        let rts = now_ms().max(ts);
        let mut updated = 0usize;
        for raw_id in ids {
            let id = raw_id.trim();
            if id.is_empty() || id == "0" {
                continue;
            }
            if let Ok(n) = c.execute(
                "UPDATE zalo_vault_messages
                 SET recalled = 1,
                     recalled_ts = CASE WHEN recalled_ts > 0 THEN recalled_ts ELSE ?2 END
                 WHERE (msg_id = ?1 OR cli_msg_id = ?1) AND recalled = 0",
                params![id, rts],
            ) {
                updated += n;
            }
        }
        if updated == 0 && !thread_id.trim().is_empty() && thread_id.trim() != "0" {
            let primary = ids[0].trim();
            let cli = ids.get(1).map(|s| s.trim()).unwrap_or("");
            if !primary.is_empty() {
                let _ = c.execute(
                    "INSERT OR IGNORE INTO zalo_vault_messages (
                        msg_id, cli_msg_id, thread_id, is_group, mine, sender, sender_uid,
                        text, msg_type, content, ts, recalled, recalled_ts, has_image
                     ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, 'Tin nhắn đã được thu hồi', 'chat.undo', '{\"recalled\":true}', ?8, 1, ?9, 0)",
                    params![
                        primary,
                        cli,
                        thread_id.trim(),
                        if is_group { 1i64 } else { 0i64 },
                        if mine { 1i64 } else { 0i64 },
                        sender,
                        sender_uid,
                        ts,
                        rts,
                    ],
                );
                updated = 1;
            }
        }
        updated
    }

    pub fn list_recalled_since(&self, since_ts: i64, limit: usize) -> Vec<ZaloVaultRecalledItem> {
        let Ok(c) = self.conn.lock() else {
            return Vec::new();
        };
        let mut stmt = match c.prepare(
            "SELECT msg_id, cli_msg_id, thread_id, is_group, mine, sender, sender_uid,
                    text, msg_type, content, ts, recalled_ts, has_image
             FROM zalo_vault_messages
             WHERE recalled = 1 AND (recalled_ts >= ?1 OR ts >= ?1)
             ORDER BY recalled_ts DESC, ts DESC
             LIMIT ?2",
        ) {
            Ok(s) => s,
            Err(_) => return Vec::new(),
        };
        let rows = stmt.query_map(params![since_ts, limit as i64], |r| {
            let msg_id: String = r.get(0)?;
            let has_img_flag: i64 = r.get(12)?;
            let has_file = has_img_flag != 0 || self.media_path_for(&msg_id).is_file();
            Ok(ZaloVaultRecalledItem {
                msg_id,
                cli_msg_id: r.get(1)?,
                thread_id: r.get(2)?,
                is_group: r.get::<_, i64>(3)? != 0,
                mine: r.get::<_, i64>(4)? != 0,
                sender: r.get(5)?,
                sender_uid: r.get(6)?,
                orig_text: r.get(7)?,
                orig_type: r.get(8)?,
                orig_content: r.get(9)?,
                ts: r.get(10)?,
                recalled_ts: r.get(11)?,
                has_cached_image: has_file,
            })
        });
        match rows {
            Ok(it) => it.flatten().collect(),
            Err(_) => Vec::new(),
        }
    }

    pub fn counts(&self) -> (i64, i64) {
        let Ok(c) = self.conn.lock() else {
            return (0, 0);
        };
        let recalled: i64 = c
            .query_row(
                "SELECT COUNT(*) FROM zalo_vault_messages WHERE recalled = 1",
                [],
                |r| r.get(0),
            )
            .unwrap_or(0);
        let total: i64 = c
            .query_row("SELECT COUNT(*) FROM zalo_vault_messages", [], |r| r.get(0))
            .unwrap_or(0);
        (recalled, total)
    }

    /// Tự dọn tin thường (`recalled = 0`) cũ hơn `cutoff_ms` để giữ ổ đĩa NUC luôn gọn;
    /// giữ nguyên 100% tin đã bị thu hồi (`recalled = 1`).
    pub fn prune_non_recalled_before(&self, cutoff_ms: i64) -> usize {
        let Ok(c) = self.conn.lock() else { return 0 };
        c.execute(
            "DELETE FROM zalo_vault_messages WHERE recalled = 0 AND ts > 0 AND ts < ?1",
            params![cutoff_ms],
        )
        .unwrap_or(0)
    }
}

struct GuardInner {
    enabled: bool,
    session: Option<ZaloVaultSession>,
    last_pc_heartbeat: Option<Instant>,
    /// Nếu PC vừa gọi `handover-to-nuc`, đặt mốc thời gian cho phép NUC mở WS (sau ~800ms).
    guard_after: Option<Instant>,
    expired: bool,
    last_error: String,
}

pub struct ZaloGuard {
    pub db: Arc<ZaloVaultDb>,
    api_token: String,
    session_file: PathBuf,
    inner: Mutex<GuardInner>,
    /// Tăng generation mỗi khi cần ngắt tức thì vòng WS đang chạy.
    ws_gen: AtomicU64,
    ws_connected: AtomicBool,
    ws_loop_active: AtomicBool,
    wake: Notify,
}

impl ZaloGuard {
    pub fn open(data_dir: &Path, api_token: String) -> Result<Arc<Self>, String> {
        let db = Arc::new(ZaloVaultDb::open(data_dir)?);
        let session_file = db.zalo_dir.join("vault_session.enc");
        let restored = std::fs::read_to_string(&session_file)
            .ok()
            .and_then(|raw| decrypt_zalo_session(&api_token, &raw).ok());
        let has_restored = restored.is_some();
        if let Some(ref s) = restored {
            eprintln!(
                "[zalo-guard] Đã nạp bản phiên Zalo mã hoá trên NUC (uid={}) — đang chờ nhịp tim PC ({PC_HEARTBEAT_TIMEOUT_SECS}s) trước khi tiếp quản.",
                s.uid
            );
        }
        Ok(Arc::new(Self {
            db,
            api_token,
            session_file,
            inner: Mutex::new(GuardInner {
                enabled: has_restored,
                session: restored,
                // Khi NUC vừa khởi động lại, chờ đủ 45s cho PC kịp gửi heartbeat (nếu PC đang mở)
                // rồi mới nhận ca gác nếu PC thật sự đang tắt.
                last_pc_heartbeat: has_restored.then(Instant::now),
                guard_after: None,
                expired: false,
                last_error: String::new(),
            }),
            ws_gen: AtomicU64::new(0),
            ws_connected: AtomicBool::new(false),
            ws_loop_active: AtomicBool::new(false),
            wake: Notify::new(),
        }))
    }

    fn save_encrypted_session_to_disk(&self, b64: &str) {
        let tmp = self.session_file.with_extension("enc.tmp");
        if std::fs::write(&tmp, b64.trim()).is_ok() {
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt as _;
                let _ = std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(0o600));
            }
            let _ = std::fs::rename(&tmp, &self.session_file);
        }
    }

    /// PC gọi định kỳ mỗi ~15 giây lúc đang mở DPChat.
    /// Đảm bảo NUC giữ chế độ `Standby` và ngắt WS ngay nếu đang trực.
    pub fn on_pc_heartbeat(
        &self,
        enabled: Option<bool>,
        session_enc: Option<&str>,
    ) -> Result<ZaloGuardStatus, String> {
        let decoded = match session_enc {
            Some(enc) if !enc.trim().is_empty() => {
                let s = decrypt_zalo_session(&self.api_token, enc)?;
                self.save_encrypted_session_to_disk(enc);
                Some(s)
            }
            _ => None,
        };
        let mut need_stop_ws = false;
        if let Ok(mut g) = self.inner.lock() {
            if let Some(en) = enabled {
                g.enabled = en;
            }
            if let Some(s) = decoded {
                g.session = Some(s);
                g.expired = false;
                g.last_error.clear();
                if enabled.is_none() {
                    g.enabled = true;
                }
            }
            g.last_pc_heartbeat = Some(Instant::now());
            g.guard_after = None;
            if self.ws_loop_active.load(Ordering::Acquire) {
                need_stop_ws = true;
            }
        }
        if need_stop_ws {
            self.ws_gen.fetch_add(1, Ordering::AcqRel);
            self.wake.notify_waiters();
        }
        Ok(self.status())
    }

    /// PC gọi TRƯỚC KHI mở WS Zalo lúc khởi động DPChat.
    /// Buộc NUC ngắt WS Zalo ngay lập tức và chờ socket đóng hẳn (tối đa 900ms) để chống đá phiên 100%.
    pub async fn handover_to_pc(&self, enabled: Option<bool>) -> (bool, ZaloGuardStatus) {
        let was_guarding = self.ws_loop_active.load(Ordering::Acquire)
            || self.ws_connected.load(Ordering::Acquire);
        if let Ok(mut g) = self.inner.lock() {
            if let Some(en) = enabled {
                g.enabled = en;
            }
            g.last_pc_heartbeat = Some(Instant::now());
            g.guard_after = None;
        }
        self.ws_gen.fetch_add(1, Ordering::AcqRel);
        self.wake.notify_waiters();

        // Chờ socket WS Zalo trên NUC đóng sạch trước khi PC mở socket mới.
        for _ in 0..36 {
            if !self.ws_loop_active.load(Ordering::Acquire)
                && !self.ws_connected.load(Ordering::Acquire)
            {
                break;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
        if was_guarding {
            eprintln!("[zalo-guard] Đã bàn giao ca gác Zalo về cho PC (WS NUC đã đóng sạch).");
        }
        (was_guarding, self.status())
    }

    /// PC gọi ngay sau khi đã đóng WS Zalo lúc thoát hẳn DPChat.
    /// NUC chờ ngắn 800ms cho kết nối TCP phía PC tan hoàn toàn rồi tiếp quản ca gác 24/7.
    pub fn handover_to_nuc(&self, session_enc: Option<&str>) -> Result<ZaloGuardStatus, String> {
        let decoded = match session_enc {
            Some(enc) if !enc.trim().is_empty() => {
                let s = decrypt_zalo_session(&self.api_token, enc)?;
                self.save_encrypted_session_to_disk(enc);
                Some(s)
            }
            _ => None,
        };
        if let Ok(mut g) = self.inner.lock() {
            if let Some(s) = decoded {
                g.session = Some(s);
                g.expired = false;
                g.last_error.clear();
            }
            if g.session.is_none() {
                return Err("Chưa có phiên Zalo trên NUC để bàn giao ca gác".into());
            }
            g.enabled = true;
            g.last_pc_heartbeat = None;
            g.guard_after = Some(Instant::now() + Duration::from_millis(800));
        }
        self.wake.notify_waiters();
        eprintln!("[zalo-guard] Nhận lệnh bàn giao ca gác Zalo từ PC -> sẽ bắt đầu trực sau 800ms.");
        Ok(self.status())
    }

    /// Người dùng chủ động dừng trực Zalo trên NUC (xoá phiên lưu đĩa, giữ nguyên 100% kho tin thu hồi).
    pub async fn stop_and_clear_session(&self) -> ZaloGuardStatus {
        if let Ok(mut g) = self.inner.lock() {
            g.enabled = false;
            g.session = None;
            g.last_pc_heartbeat = None;
            g.guard_after = None;
            g.expired = false;
            g.last_error.clear();
        }
        let _ = std::fs::remove_file(&self.session_file);
        self.ws_gen.fetch_add(1, Ordering::AcqRel);
        self.wake.notify_waiters();
        for _ in 0..24 {
            if !self.ws_loop_active.load(Ordering::Acquire) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
        eprintln!("[zalo-guard] Đã dừng trực Zalo trên NUC (giữ nguyên kho tin thu hồi).");
        self.status()
    }

    fn should_guard_now(&self) -> Option<ZaloVaultSession> {
        let g = self.inner.lock().ok()?;
        if !g.enabled || g.expired {
            return None;
        }
        let sess = g.session.as_ref()?;
        if let Some(after) = g.guard_after {
            if Instant::now() < after {
                return None;
            }
        }
        if let Some(hb) = g.last_pc_heartbeat {
            if hb.elapsed() < Duration::from_secs(PC_HEARTBEAT_TIMEOUT_SECS) {
                return None;
            }
        }
        Some(sess.clone())
    }

    pub fn status(&self) -> ZaloGuardStatus {
        let (recalled_count, cached_count) = self.db.counts();
        let ws_connected = self.ws_connected.load(Ordering::Acquire);
        let Ok(g) = self.inner.lock() else {
            return ZaloGuardStatus {
                mode: "disabled".into(),
                recalled_count,
                cached_count,
                ..Default::default()
            };
        };
        let has_session = g.session.is_some();
        let uid = g
            .session
            .as_ref()
            .map(|s| s.uid.clone())
            .unwrap_or_default();
        let mode = if !g.enabled || !has_session {
            "disabled"
        } else if g.expired {
            "expired"
        } else if ws_connected || self.ws_loop_active.load(Ordering::Acquire) {
            "guarding"
        } else {
            "standby"
        };
        ZaloGuardStatus {
            mode: mode.into(),
            uid,
            has_session,
            ws_connected,
            recalled_count,
            cached_count,
            last_error: g.last_error.clone(),
        }
    }

    /// Vòng lặp chính chạy nền 24/7 trên Intel NUC.
    pub async fn run_worker(self: Arc<Self>) {
        let mut last_prune = Instant::now();
        let mut backoff_secs = 2u64;
        loop {
            if last_prune.elapsed() >= Duration::from_secs(6 * 3600) {
                let cutoff = now_ms() - 14 * 24 * 3600 * 1000;
                let pruned = self.db.prune_non_recalled_before(cutoff);
                if pruned > 0 {
                    eprintln!("[zalo-guard] Đã dọn {pruned} tin Zalo thường cũ hơn 14 ngày (giữ 100% tin thu hồi).");
                }
                last_prune = Instant::now();
            }

            let Some(sess) = self.should_guard_now() else {
                backoff_secs = 2;
                tokio::select! {
                    _ = self.wake.notified() => {}
                    _ = tokio::time::sleep(Duration::from_secs(2)) => {}
                }
                continue;
            };

            let gen = self.ws_gen.load(Ordering::Acquire);
            self.ws_loop_active.store(true, Ordering::Release);
            let outcome = self.run_single_ws_round(&sess, gen).await;
            self.ws_connected.store(false, Ordering::Release);
            self.ws_loop_active.store(false, Ordering::Release);

            match outcome {
                GuardRoundOutcome::YieldedToPc => {
                    backoff_secs = 2;
                }
                GuardRoundOutcome::Expired => {
                    if let Ok(mut g) = self.inner.lock() {
                        g.expired = true;
                        g.last_error = "Phiên Zalo trên NUC đã hết hạn (code 600) — sẽ tự cập nhật lại khi bạn mở DPChat trên PC.".into();
                    }
                    eprintln!("[zalo-guard] Phiên Zalo hết hạn (600) -> dừng trực chờ PC đồng bộ phiên mới.");
                    backoff_secs = 2;
                }
                GuardRoundOutcome::Disconnected { received, err } => {
                    if let Some(e) = err {
                        if let Ok(mut g) = self.inner.lock() {
                            g.last_error = e;
                        }
                    }
                    if received {
                        backoff_secs = 2;
                    }
                    tokio::select! {
                        _ = self.wake.notified() => {}
                        _ = tokio::time::sleep(Duration::from_secs(backoff_secs)) => {}
                    }
                    backoff_secs = (backoff_secs * 2).min(30);
                }
            }
        }
    }

    async fn run_single_ws_round(&self, sess: &ZaloVaultSession, gen: u64) -> GuardRoundOutcome {
        let ua = if sess.user_agent.trim().is_empty() {
            PC_USER_AGENT
        } else {
            sess.user_agent.trim()
        };
        let t = now_ms();
        let mut last_err: Option<String> = None;
        for raw_ws in &sess.zpw_ws {
            if self.ws_gen.load(Ordering::Acquire) != gen || self.should_guard_now().is_none() {
                return GuardRoundOutcome::YieldedToPc;
            }
            let base = raw_ws.trim().trim_end_matches('/');
            if base.is_empty() {
                continue;
            }
            let url = format!("{base}/?zpw_ver={PC_API_VERSION}&zpw_type={PC_API_TYPE}&t={t}");
            match WsConnection::connect(&url, &sess.cookies, ua).await {
                Ok(mut conn) => {
                    if self.ws_gen.load(Ordering::Acquire) != gen
                        || self.should_guard_now().is_none()
                    {
                        return GuardRoundOutcome::YieldedToPc;
                    }
                    self.ws_connected.store(true, Ordering::Release);
                    if let Ok(mut g) = self.inner.lock() {
                        g.last_error.clear();
                    }
                    eprintln!("[zalo-guard] Đã vào ca gác Zalo 24/7 (chế độ Chỉ-đọc, uid={}).", sess.uid);
                    return self.guard_ws_loop(&mut conn, sess, ua, gen).await;
                }
                Err(e) => {
                    last_err = Some(format!("Kết nối WS Zalo lỗi: {e}"));
                }
            }
        }
        GuardRoundOutcome::Disconnected {
            received: false,
            err: last_err,
        }
    }

    async fn guard_ws_loop(
        &self,
        conn: &mut WsConnection,
        sess: &ZaloVaultSession,
        ua: &str,
        gen: u64,
    ) -> GuardRoundOutcome {
        let mut opened = false;
        let mut received = false;
        let mut nreq = 0u32;
        let mut last_rx = Instant::now();
        let mut last_hb = Instant::now();
        let mut last_ping: Option<Instant> = None;
        let mut hb_interval = Duration::from_secs(ZALO_HEARTBEAT_SECS);

        loop {
            if self.ws_gen.load(Ordering::Acquire) != gen || self.should_guard_now().is_none() {
                return GuardRoundOutcome::YieldedToPc;
            }
            let tick = tokio::time::sleep(Duration::from_millis(300));
            tokio::pin!(tick);
            tokio::select! {
                _ = self.wake.notified() => {
                    if self.ws_gen.load(Ordering::Acquire) != gen || self.should_guard_now().is_none() {
                        return GuardRoundOutcome::YieldedToPc;
                    }
                }
                _ = &mut tick => {
                    if self.ws_gen.load(Ordering::Acquire) != gen || self.should_guard_now().is_none() {
                        return GuardRoundOutcome::YieldedToPc;
                    }
                    let idle = last_rx.elapsed();
                    if idle >= Duration::from_secs(WS_DEAD_TIMEOUT_SECS) {
                        return GuardRoundOutcome::Disconnected {
                            received,
                            err: Some("WS Zalo quá thời gian chờ phản hồi".into()),
                        };
                    }
                    if opened && last_hb.elapsed() >= hb_interval {
                        let hb_body = json!({ "eventId": now_ms() }).to_string();
                        if let Err(e) = conn.send_cmd(2, 1, &hb_body).await {
                            return GuardRoundOutcome::Disconnected {
                                received,
                                err: Some(format!("WS heartbeat lỗi: {e}")),
                            };
                        }
                        last_hb = Instant::now();
                    }
                    if idle >= Duration::from_secs(WS_PING_IDLE_SECS)
                        && last_ping.is_none_or(|p| p.elapsed() >= Duration::from_secs(WS_PING_IDLE_SECS))
                    {
                        if let Err(e) = conn.send_ping().await {
                            return GuardRoundOutcome::Disconnected {
                                received,
                                err: Some(format!("WS ping lỗi: {e}")),
                            };
                        }
                        last_ping = Some(Instant::now());
                    }
                }
                next = conn.next_poll() => {
                    match next {
                        Ok(WsPoll::Alive) => {
                            last_rx = Instant::now();
                            last_ping = None;
                        }
                        Ok(WsPoll::Event(v)) => {
                            last_rx = Instant::now();
                            last_ping = None;
                            if is_session_expired(&v) {
                                return GuardRoundOutcome::Expired;
                            }
                            if !opened && v.pointer("/data/qCmds").is_some() {
                                opened = true;
                                if let Some(secs) = server_heartbeat_secs(&v) {
                                    hb_interval = Duration::from_secs(secs);
                                }
                                last_hb = Instant::now();
                                open_readonly_queues(conn, &v, &mut nreq).await;
                            }
                            if opened {
                                received = true;
                            }
                            self.handle_ws_event(&v, &sess.uid, &sess.cookies, ua);
                        }
                        Ok(WsPoll::Closed) => {
                            return GuardRoundOutcome::Disconnected { received, err: None };
                        }
                        Err(e) => {
                            return GuardRoundOutcome::Disconnected {
                                received,
                                err: Some(format!("WS đọc lỗi: {e}")),
                            };
                        }
                    }
                }
            }
        }
    }

    fn handle_ws_event(&self, v: &Value, me_uid: &str, cookies: &str, ua: &str) {
        let Some(data) = v.get("data") else { return };
        let mut items: Vec<(&Value, bool)> = Vec::new();
        for key in ["msgs", "pageMsgs", "oaMsgs"] {
            if let Some(arr) = data.get(key).and_then(Value::as_array) {
                for m in arr {
                    items.push((m, false));
                }
            }
        }
        if let Some(arr) = data.get("groupMsgs").and_then(Value::as_array) {
            for m in arr {
                items.push((m, true));
            }
        }
        if items.is_empty()
            && (data.get("msgId").is_some()
                || data.get("cliMsgId").is_some()
                || data.get("msgType").is_some())
        {
            items.push((data, false));
        }

        for (m, from_group_arr) in items {
            let s = |k: &str| -> String {
                match m.get(k) {
                    Some(Value::String(x)) => x.clone(),
                    Some(Value::Number(n)) => n.to_string(),
                    _ => String::new(),
                }
            };
            let msg_type = s("msgType");
            let from = s("uidFrom");
            let to = s("idTo");
            let msg_key = s("msgKey");
            let mine = !me_uid.is_empty() && (from == me_uid || from == "0");
            let is_group = from_group_arr || msg_key.starts_with("group/");
            let thread_id = if is_group {
                let raw = if msg_key.starts_with("group/") {
                    msg_key.trim_start_matches("group/").to_string()
                } else if !to.is_empty() && to != "0" {
                    to.clone()
                } else {
                    from.clone()
                };
                if raw.starts_with("group_") {
                    raw
                } else if !raw.is_empty() {
                    format!("group_{raw}")
                } else {
                    String::new()
                }
            } else if mine {
                to.clone()
            } else {
                from.clone()
            };
            let ts = s("ts").parse::<i64>().unwrap_or_else(|_| now_ms());
            let sender = s("dName");
            let sender_uid = if mine { me_uid.to_string() } else { from.clone() };
            let content_val = m.get("content").cloned().unwrap_or(Value::Null);
            let content_json = match &content_val {
                Value::String(x) => x.clone(),
                Value::Null => String::new(),
                other => other.to_string(),
            };

            if msg_type == "chat.undo" {
                let ids = extract_recalled_ids(&content_json);
                let n = self
                    .db
                    .mark_recalled(&ids, &thread_id, is_group, mine, &sender, &sender_uid, ts);
                if n > 0 {
                    eprintln!(
                        "[zalo-guard] Đã bắt được sự kiện thu hồi Zalo (thread={}, ids={:?}) — nội dung gốc đã bảo toàn!",
                        thread_id, ids
                    );
                }
                continue;
            }

            if thread_id.is_empty() || thread_id == "0" {
                continue;
            }
            let msg_id = s("msgId");
            let cli_msg_id = s("cliMsgId");
            let text = extract_display_text(&msg_type, &content_val, &content_json);
            let effective_type = if msg_type.is_empty() {
                "webchat".to_string()
            } else {
                msg_type.clone()
            };

            self.db.save_incoming(
                &msg_id,
                &cli_msg_id,
                &thread_id,
                is_group,
                mine,
                &sender,
                &sender_uid,
                &text,
                &effective_type,
                &content_json,
                ts,
            );

            // Nếu là ảnh: tải sẵn bản sao .jpg vào ổ đĩa NUC ngay trước khi có thể bị thu hồi sau vài giây!
            if effective_type == "chat.photo" || effective_type.contains("photo") {
                if let Some(img_url) = extract_image_url(&content_val, &content_json) {
                    let key_id = if !msg_id.is_empty() && msg_id != "0" {
                        msg_id.clone()
                    } else {
                        cli_msg_id.clone()
                    };
                    if !key_id.is_empty() {
                        let db = self.db.clone();
                        let ck = cookies.to_string();
                        let ua_owned = ua.to_string();
                        tokio::spawn(async move {
                            download_and_cache_image(db, key_id, img_url, ck, ua_owned).await;
                        });
                    }
                }
            }
        }
    }
}

enum GuardRoundOutcome {
    YieldedToPc,
    Expired,
    Disconnected { received: bool, err: Option<String> },
}

fn is_session_expired(v: &Value) -> bool {
    v.get("error_code")
        .or_else(|| v.pointer("/data/error_code"))
        .and_then(Value::as_i64)
        == Some(SESSION_EXPIRED_CODE)
}

fn server_heartbeat_secs(v: &Value) -> Option<u64> {
    let raw = v
        .pointer("/data/heartbeat")
        .or_else(|| v.pointer("/data/pingInterval"))
        .and_then(Value::as_u64)?;
    let secs = if raw >= 1000 { raw / 1000 } else { raw };
    Some(secs.clamp(30, 180))
}

/// Mở đúng các queue nhận tin nhắn realtime (chỉ-đọc, KHÔNG mở reaction cũ, KHÔNG gửi delivered/seen).
async fn open_readonly_queues(conn: &mut WsConnection, v: &Value, nreq: &mut u32) {
    for key in ["/data/qCmds", "/data/ctrl_qCmds"] {
        let Some(arr) = v.pointer(key).and_then(Value::as_array) else {
            continue;
        };
        for q in arr {
            let cmd = q.get("cmd").and_then(Value::as_u64).unwrap_or(0) as u16;
            let sub = q.get("subCmd").and_then(Value::as_u64).unwrap_or(0) as u8;
            if cmd == 0 || matches!(cmd, 610 | 611) {
                continue;
            }
            let req_id = format!("vreq_{}", *nreq);
            *nreq += 1;
            let body = json!({
                "first": true,
                "reqId": req_id,
                "lastId": 1,
                "preIds": [],
            });
            let _ = conn.send_cmd(cmd, sub, &body.to_string()).await;
        }
    }
}

pub fn extract_recalled_ids(content_json: &str) -> Vec<String> {
    let mut ids = Vec::new();
    let Ok(val) = serde_json::from_str::<Value>(content_json) else {
        return ids;
    };
    let mut push_id = |v: Option<&Value>| {
        let s = match v {
            Some(Value::String(x)) => x.trim().to_string(),
            Some(Value::Number(n)) => n.to_string(),
            _ => String::new(),
        };
        if !s.is_empty() && s != "0" && !ids.contains(&s) {
            ids.push(s);
        }
    };
    for key in ["globalMsgId", "cliMsgId", "msgId", "realMsgId"] {
        push_id(val.get(key));
    }
    if let Some(params_val) = val.get("params") {
        let parsed = match params_val {
            Value::String(s) => serde_json::from_str::<Value>(s).ok(),
            other => Some(other.clone()),
        };
        if let Some(p) = parsed {
            for key in ["globalMsgId", "cliMsgId", "msgId", "realMsgId"] {
                push_id(p.get(key));
            }
        }
    }
    ids
}

fn extract_display_text(msg_type: &str, content_val: &Value, content_json: &str) -> String {
    if let Value::String(s) = content_val {
        let trimmed = s.trim();
        if !trimmed.starts_with('{') && !trimmed.starts_with('[') && !trimmed.is_empty() {
            return trimmed.to_string();
        }
    }
    let parsed = serde_json::from_str::<Value>(content_json).ok();
    if let Some(obj) = parsed.as_ref().and_then(Value::as_object) {
        for k in ["title", "description", "text", "msg"] {
            if let Some(s) = obj.get(k).and_then(Value::as_str) {
                if !s.trim().is_empty() {
                    return s.trim().to_string();
                }
            }
        }
    }
    match msg_type {
        "chat.photo" => "[Hình ảnh]".into(),
        "chat.video.msg" => "[Video]".into(),
        "chat.voice" => "[Tin nhắn thoại]".into(),
        "share.file" => "[Tệp đính kèm]".into(),
        "chat.sticker" => "[Nhãn dán]".into(),
        _ => String::new(),
    }
}

fn extract_image_url(content_val: &Value, content_json: &str) -> Option<String> {
    let parsed = match content_val {
        Value::Object(_) => Some(content_val.clone()),
        _ => serde_json::from_str::<Value>(content_json).ok(),
    }?;
    for k in ["href", "hdUrl", "normalUrl", "thumb", "url"] {
        if let Some(u) = parsed.get(k).and_then(Value::as_str) {
            let t = u.trim();
            if t.starts_with("https://") || t.starts_with("http://") {
                return Some(t.to_string());
            }
        }
    }
    None
}

async fn download_and_cache_image(
    db: Arc<ZaloVaultDb>,
    key_id: String,
    url: String,
    cookies: String,
    ua: String,
) {
    let dest = db.media_path_for(&key_id);
    if dest.is_file() {
        db.mark_has_image(&key_id);
        return;
    }
    let Ok(client) = reqwest::Client::builder()
        .timeout(Duration::from_secs(15))
        .build()
    else {
        return;
    };
    let mut req = client.get(&url).header("User-Agent", ua);
    if !cookies.trim().is_empty() {
        req = req.header("Cookie", cookies);
    }
    if let Ok(resp) = req.send().await {
        if resp.status().is_success() {
            if let Ok(bytes) = resp.bytes().await {
                if !bytes.is_empty() && bytes.len() <= MAX_CACHED_IMAGE_BYTES {
                    let tmp = dest.with_extension("jpg.tmp");
                    if tokio::fs::write(&tmp, &bytes).await.is_ok()
                        && tokio::fs::rename(&tmp, &dest).await.is_ok()
                    {
                        db.mark_has_image(&key_id);
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn session_aes256_gcm_roundtrip_and_wrong_token_fails() {
        let sess = ZaloVaultSession {
            uid: "2079426429".into(),
            cookies: "zpw_sek=abc; zpsid=xyz".into(),
            zpw_ws: vec!["wss://ws1.chat.zalo.me".into()],
            user_agent: PC_USER_AGENT.into(),
        };
        let enc = encrypt_zalo_session("super_secret_vault_token_12345678", &sess).unwrap();
        let dec = decrypt_zalo_session("super_secret_vault_token_12345678", &enc).unwrap();
        assert_eq!(dec.uid, sess.uid);
        assert_eq!(dec.cookies, sess.cookies);
        assert_eq!(dec.zpw_ws, sess.zpw_ws);
        assert!(decrypt_zalo_session("wrong_vault_token_99999999999", &enc).is_err());
    }

    #[test]
    fn zalo_vault_db_preserves_original_content_on_undo_and_prunes_old_normal() {
        let dir = std::env::temp_dir().join(format!("dpchat_zguard_test_{}", now_ms()));
        let db = ZaloVaultDb::open(&dir).unwrap();
        db.save_incoming(
            "9001",
            "cli_9001",
            "friend_1",
            false,
            false,
            "Khánh Huyền",
            "friend_1",
            "Nội dung mật gửi lúc tắt PC",
            "webchat",
            "Nội dung mật gửi lúc tắt PC",
            1_700_000_000_000,
        );
        db.save_incoming(
            "9002",
            "cli_9002",
            "friend_1",
            false,
            false,
            "Khánh Huyền",
            "friend_1",
            "Tin bình thường rất cũ",
            "webchat",
            "Tin bình thường rất cũ",
            1_000_000,
        );
        let ids = extract_recalled_ids(r#"{"params":"{\"globalMsgId\":\"9001\",\"cliMsgId\":\"cli_9001\"}"}"#);
        assert_eq!(ids, vec!["9001".to_string(), "cli_9001".to_string()]);

        let marked = db.mark_recalled(&ids, "friend_1", false, false, "Khánh Huyền", "friend_1", 1_700_000_005_000);
        assert_eq!(marked, 1);

        let pruned = db.prune_non_recalled_before(1_600_000_000_000);
        assert_eq!(pruned, 1);

        let recalled = db.list_recalled_since(0, 50);
        assert_eq!(recalled.len(), 1);
        assert_eq!(recalled[0].msg_id, "9001");
        assert_eq!(recalled[0].orig_text, "Nội dung mật gửi lúc tắt PC");
        assert_eq!(recalled[0].orig_type, "webchat");

        let _ = std::fs::remove_dir_all(&dir);
    }
}
