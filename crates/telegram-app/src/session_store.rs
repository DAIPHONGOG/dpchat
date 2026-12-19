//! Lưu trữ phiên MTProto 2.0 thuần Rust (JSON Portable, không phụ thuộc `libsql`)
//! và cấu hình `API_ID`/`API_HASH` (ưu tiên tệp cục bộ `<data_dir>/telegram-api.json`,
//! dự phòng tự động bằng cấu hình mặc định nhúng ngoài Git lúc biên dịch).

use std::collections::HashMap;
use std::fmt;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use grammers_session::types::{ChannelState, DcOption, PeerId, PeerInfo, UpdateState, UpdatesState};
use grammers_session::{BoxFuture, Session, SessionData};
use serde::{Deserialize, Serialize};

mod embedded_tg_api {
    include!(concat!(env!("OUT_DIR"), "/embedded_tg_api.rs"));
}

/// Nguồn gốc của cặp `API_ID` / `API_HASH` đang được sử dụng.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TelegramApiSource {
    /// Người dùng tự nhập riêng trên máy (ưu tiên cao nhất, không bị NUC tự ghi đè).
    Custom,
    /// Đồng bộ tự động từ Trạm Intel NUC (`dpchat-vault`) để xoay đổi từ xa khi cần.
    Nuc,
    /// Tích hợp sẵn mặc định trong gói DPChat khi biên dịch (máy mới quét QR ngay).
    Embedded,
}

/// Cấu hình API chính chủ Telegram (tạo miễn phí tại `https://my.telegram.org/apps`).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct TelegramApiConfig {
    pub api_id: i32,
    pub api_hash: String,
    /// Nguồn lưu cấu hình cục bộ (`"custom"` hoặc `"nuc"`). Tệp cũ không có trường này hiểu là `"custom"`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<String>,
}

impl TelegramApiConfig {
    pub fn is_valid(&self) -> bool {
        self.api_id > 0 && self.api_hash.trim().len() >= 16
    }

    pub fn config_path(data_dir: &Path) -> PathBuf {
        data_dir.join("telegram-api.json")
    }

    /// Giải mã cặp API mặc định được nhúng ngoài Git lúc biên dịch (nếu bản dựng có nạp sẵn).
    /// Dùng `std::hint::black_box` để chặn LLVM constant-folding lúc release/LTO, đảm bảo không lộ chuỗi thô trong binary.
    pub fn embedded_default() -> Option<Self> {
        if !std::hint::black_box(embedded_tg_api::HAS_EMBEDDED_TG_API) {
            return None;
        }
        let key = std::hint::black_box(embedded_tg_api::EMBEDDED_TG_API_XOR_KEY);
        let id_mask = u32::from_le_bytes([key[0], key[5], key[10], key[15]]) ^ 0x5A3C_96E1;
        let masked_id = std::hint::black_box(embedded_tg_api::EMBEDDED_TG_API_MASKED_ID);
        let api_id = (masked_id ^ id_mask) as i32;
        let obf = std::hint::black_box(embedded_tg_api::EMBEDDED_TG_API_HASH_OBF);
        let raw_bytes: Vec<u8> = obf
            .iter()
            .enumerate()
            .map(|(i, &b)| {
                std::hint::black_box(b) ^ key[i % key.len()] ^ ((i as u8).wrapping_mul(37))
            })
            .collect();
        let api_hash = String::from_utf8(raw_bytes).ok()?;
        let cfg = Self {
            api_id,
            api_hash,
            source: Some("embedded".to_string()),
        };
        cfg.is_valid().then_some(cfg)
    }

    /// Chỉ đọc cấu hình cục bộ tại `<data_dir>/telegram-api.json` (không fallback nhúng sẵn).
    pub fn load_local(data_dir: &Path) -> Option<Self> {
        let raw = std::fs::read_to_string(Self::config_path(data_dir)).ok()?;
        let cfg: Self = serde_json::from_str(&raw).ok()?;
        cfg.is_valid().then_some(cfg)
    }

    /// Nạp cấu hình hiệu lực theo thứ tự ưu tiên:
    /// 1. `<data_dir>/telegram-api.json` (API riêng người dùng hoặc API đồng bộ từ Trạm NUC)
    /// 2. Cấu hình mặc định nhúng sẵn trong `dpchat.exe` lúc build.
    pub fn load(data_dir: &Path) -> Option<Self> {
        Self::load_local(data_dir).or_else(Self::embedded_default)
    }

    /// Xác định nguồn gốc cấu hình Telegram API hiện tại.
    pub fn effective_source(data_dir: &Path) -> Option<TelegramApiSource> {
        if let Some(local) = Self::load_local(data_dir) {
            return Some(if local.source.as_deref() == Some("nuc") {
                TelegramApiSource::Nuc
            } else {
                TelegramApiSource::Custom
            });
        }
        Self::embedded_default().map(|_| TelegramApiSource::Embedded)
    }

    pub fn save(&self, data_dir: &Path) -> Result<(), String> {
        let src = self.source.as_deref().unwrap_or("custom");
        self.save_with_source(data_dir, src)
    }

    pub fn save_with_source(&self, data_dir: &Path, source: &str) -> Result<(), String> {
        if !self.is_valid() {
            return Err("API_ID phải là số nguyên dương và API_HASH tối thiểu 16 ký tự".into());
        }
        let _ = std::fs::create_dir_all(data_dir);
        let path = Self::config_path(data_dir);
        let tmp = path.with_extension("json.tmp");
        let clean = Self {
            api_id: self.api_id,
            api_hash: self.api_hash.trim().to_string(),
            source: Some(source.to_string()),
        };
        let bytes = serde_json::to_vec_pretty(&clean).map_err(|e| e.to_string())?;
        write_private_atomic(&tmp, &path, &bytes)
    }

    /// Xoá tệp `<data_dir>/telegram-api.json` để quay về dùng cấu hình nhúng mặc định của DPChat.
    pub fn clear_local(data_dir: &Path) -> Result<(), String> {
        let path = Self::config_path(data_dir);
        if path.exists() {
            std::fs::remove_file(&path).map_err(|e| format!("xoá {}: {e}", path.display()))?;
        }
        Ok(())
    }
}

#[derive(Serialize, Deserialize)]
struct PersistedSessionData {
    home_dc: i32,
    dc_options: Vec<DcOption>,
    peer_infos: Vec<PeerInfo>,
    updates_state: UpdatesState,
}

impl From<&SessionData> for PersistedSessionData {
    fn from(d: &SessionData) -> Self {
        Self {
            home_dc: d.home_dc,
            dc_options: d.dc_options.values().cloned().collect(),
            peer_infos: d.peer_infos.values().cloned().collect(),
            updates_state: d.updates_state.clone(),
        }
    }
}

impl From<PersistedSessionData> for SessionData {
    fn from(p: PersistedSessionData) -> Self {
        let mut base = SessionData::default();
        base.home_dc = p.home_dc;
        for opt in p.dc_options {
            base.dc_options.insert(opt.id, opt);
        }
        let mut peers = HashMap::with_capacity(p.peer_infos.len());
        for pi in p.peer_infos {
            peers.insert(pi.id(), pi);
        }
        base.peer_infos = peers;
        base.updates_state = p.updates_state;
        base
    }
}

#[derive(Debug)]
pub enum FileSessionError {
    Poisoned,
}

impl fmt::Display for FileSessionError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "telegram session lock poisoned")
    }
}

impl std::error::Error for FileSessionError {}

/// Session MTProto lưu bền vững ra đĩa dạng JSON nguyên tử (`chmod 0600` trên Unix).
pub struct FileBackedSession {
    path: PathBuf,
    data: Mutex<SessionData>,
}

impl FileBackedSession {
    pub fn open(path: PathBuf) -> Self {
        let loaded = std::fs::read(&path)
            .ok()
            .and_then(|b| serde_json::from_slice::<PersistedSessionData>(&b).ok())
            .map(SessionData::from)
            .unwrap_or_default();
        Self {
            path,
            data: Mutex::new(loaded),
        }
    }

    pub fn persist_now(&self) {
        let Ok(g) = self.data.lock() else { return };
        let snap = PersistedSessionData::from(&*g);
        drop(g);
        if let Some(parent) = self.path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        if let Ok(bytes) = serde_json::to_vec(&snap) {
            let tmp = self.path.with_extension("json.tmp");
            let _ = write_private_atomic(&tmp, &self.path, &bytes);
        }
    }

    pub fn has_auth_keys(&self) -> bool {
        self.data
            .lock()
            .map(|g| g.dc_options.values().any(|d| d.auth_key.is_some()))
            .unwrap_or(false)
    }

    pub fn clear_file(&self) {
        if let Ok(mut g) = self.data.lock() {
            *g = SessionData::default();
        }
        let _ = std::fs::remove_file(&self.path);
    }
}

impl Session for FileBackedSession {
    type Error = FileSessionError;

    fn home_dc_id(&self) -> Result<i32, Self::Error> {
        Ok(self
            .data
            .lock()
            .map_err(|_| FileSessionError::Poisoned)?
            .home_dc)
    }

    fn set_home_dc_id(&self, dc_id: i32) -> BoxFuture<'_, Result<(), Self::Error>> {
        Box::pin(async move {
            {
                let mut g = self.data.lock().map_err(|_| FileSessionError::Poisoned)?;
                g.home_dc = dc_id;
            }
            self.persist_now();
            Ok(())
        })
    }

    fn dc_option(&self, dc_id: i32) -> Result<Option<DcOption>, Self::Error> {
        Ok(self
            .data
            .lock()
            .map_err(|_| FileSessionError::Poisoned)?
            .dc_options
            .get(&dc_id)
            .cloned())
    }

    fn set_dc_option(&self, dc_option: &DcOption) -> BoxFuture<'_, Result<(), Self::Error>> {
        let opt = dc_option.clone();
        Box::pin(async move {
            {
                let mut g = self.data.lock().map_err(|_| FileSessionError::Poisoned)?;
                g.dc_options.insert(opt.id, opt);
            }
            self.persist_now();
            Ok(())
        })
    }

    fn peer(&self, peer: PeerId) -> BoxFuture<'_, Result<Option<PeerInfo>, Self::Error>> {
        Box::pin(async move {
            Ok(self
                .data
                .lock()
                .map_err(|_| FileSessionError::Poisoned)?
                .peer_infos
                .get(&peer)
                .cloned())
        })
    }

    fn cache_peer(&self, peer: PeerInfo) -> BoxFuture<'_, Result<(), Self::Error>> {
        Box::pin(async move {
            let need_save = {
                let mut g = self.data.lock().map_err(|_| FileSessionError::Poisoned)?;
                let is_self = matches!(peer, PeerInfo::User { is_self: Some(true), .. });
                let prev_len = g.peer_infos.len();
                g.peer_infos
                    .entry(peer.id())
                    .or_insert_with(|| peer.clone())
                    .extend_info(&peer);
                is_self || g.peer_infos.len() != prev_len
            };
            if need_save {
                self.persist_now();
            }
            Ok(())
        })
    }

    fn updates_state(&self) -> BoxFuture<'_, Result<UpdatesState, Self::Error>> {
        Box::pin(async move {
            Ok(self
                .data
                .lock()
                .map_err(|_| FileSessionError::Poisoned)?
                .updates_state
                .clone())
        })
    }

    fn set_update_state(&self, update: UpdateState) -> BoxFuture<'_, Result<(), Self::Error>> {
        Box::pin(async move {
            {
                let mut g = self.data.lock().map_err(|_| FileSessionError::Poisoned)?;
                match update {
                    UpdateState::All(s) => g.updates_state = s,
                    UpdateState::Primary { pts, date, seq } => {
                        g.updates_state.pts = pts;
                        g.updates_state.date = date;
                        g.updates_state.seq = seq;
                    }
                    UpdateState::Secondary { qts } => {
                        g.updates_state.qts = qts;
                    }
                    UpdateState::Channel { id, pts } => {
                        g.updates_state.channels.retain(|c| c.id != id);
                        g.updates_state.channels.push(ChannelState { id, pts });
                    }
                }
            }
            self.persist_now();
            Ok(())
        })
    }
}

fn write_private_atomic(tmp: &Path, dest: &Path, bytes: &[u8]) -> Result<(), String> {
    std::fs::write(tmp, bytes).map_err(|e| format!("ghi {}: {e}", tmp.display()))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        let _ = std::fs::set_permissions(tmp, std::fs::Permissions::from_mode(0o600));
    }
    std::fs::rename(tmp, dest).map_err(|e| format!("đổi tên {}: {e}", dest.display()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn api_config_roundtrip_and_validation() {
        let dir = std::env::temp_dir().join(format!("dpchat_tg_cfg_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let bad = TelegramApiConfig {
            api_id: 0,
            api_hash: "short".into(),
            source: None,
        };
        assert!(!bad.is_valid());
        assert!(bad.save(&dir).is_err());

        let ok = TelegramApiConfig {
            api_id: 123456,
            api_hash: "0123456789abcdef0123456789abcdef".into(),
            source: Some("custom".into()),
        };
        ok.save(&dir).unwrap();
        let loaded = TelegramApiConfig::load(&dir).unwrap();
        assert_eq!(loaded, ok);
        assert_eq!(
            TelegramApiConfig::effective_source(&dir),
            Some(TelegramApiSource::Custom)
        );

        let nuc_cfg = TelegramApiConfig {
            api_id: 654321,
            api_hash: "fedcba9876543210fedcba9876543210".into(),
            source: None,
        };
        nuc_cfg.save_with_source(&dir, "nuc").unwrap();
        assert_eq!(
            TelegramApiConfig::effective_source(&dir),
            Some(TelegramApiSource::Nuc)
        );

        TelegramApiConfig::clear_local(&dir).unwrap();
        assert!(TelegramApiConfig::load_local(&dir).is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn embedded_api_fallback_and_xor_decode_match_env() {
        let dir = std::env::temp_dir().join(format!("dpchat_tg_emb_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let _ = std::fs::create_dir_all(&dir);

        if let (Ok(id_s), Ok(hash_s)) = (
            std::env::var("DPCHAT_TG_API_ID"),
            std::env::var("DPCHAT_TG_API_HASH"),
        ) {
            if let Ok(expected_id) = id_s.trim().parse::<i32>() {
                let emb = TelegramApiConfig::embedded_default()
                    .expect("bản build có biến môi trường phải giải mã được embedded_default");
                assert_eq!(emb.api_id, expected_id);
                assert_eq!(emb.api_hash, hash_s.trim());
                assert_eq!(
                    TelegramApiConfig::effective_source(&dir),
                    Some(TelegramApiSource::Embedded)
                );
                let loaded = TelegramApiConfig::load(&dir).unwrap();
                assert_eq!(loaded.api_id, expected_id);
                assert_eq!(loaded.api_hash, hash_s.trim());
            }
        }
        let _ = std::fs::remove_dir_all(&dir);
    }
}
