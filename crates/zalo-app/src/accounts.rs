//! Quản lý đa tài khoản (Multi-Account) kèm mã PIN riêng cho từng tài khoản.
//!
//! Cấu trúc lưu trữ trên đĩa (`<data_dir>`):
//! - `accounts_index.json`: danh sách tài khoản đã đăng nhập (metadata hiển thị + hash PIN Argon2id riêng từng uid).
//! - `accounts/<uid>/session.json`: bản sao phiên đã mã hoá Envelope của từng tài khoản.
//! - `accounts/<uid>/zalo-lite.db`, `thumbs/`, `files/`: kho dữ liệu tách biệt hoàn toàn theo từng tài khoản.
//! - `session.json` ở gốc `<data_dir>`: luôn phản ánh phiên của tài khoản đang hoạt động (tương thích ngược 100%).

use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::core::AppCore;
use crate::db::account_dir as account_data_dir_for;
use crate::session::{remove_dir_windows_safe, session_path};
use crate::vault;

pub const ACCOUNT_PIN_DIGITS: usize = 6;
const ACCOUNTS_INDEX_FILE: &str = "accounts_index.json";

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct SavedAccountEntry {
    uid: String,
    #[serde(default)]
    name: String,
    #[serde(default)]
    avatar: String,
    #[serde(default)]
    last_used_ms: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pin_salt: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pin_hash: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct AccountsIndex {
    #[serde(default)]
    active_uid: String,
    #[serde(default)]
    accounts: Vec<SavedAccountEntry>,
}

/// Tóm tắt tài khoản đã lưu để hiển thị trên giao diện chuyển tài khoản.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AccountSummary {
    pub uid: String,
    pub name: String,
    pub avatar: String,
    pub active: bool,
    pub has_pin: bool,
    pub last_used_ms: i64,
}

fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

/// Kiểm tra mã PIN tài khoản hợp lệ: đúng 6 chữ số `0-9`.
pub fn valid_pin(pin: &str) -> bool {
    let p = pin.trim();
    p.len() == ACCOUNT_PIN_DIGITS && p.bytes().all(|b| b.is_ascii_digit())
}

fn index_path(data_dir: &Path) -> PathBuf {
    data_dir.join(ACCOUNTS_INDEX_FILE)
}

pub fn account_session_path(data_dir: &Path, uid: &str) -> Option<PathBuf> {
    account_data_dir_for(data_dir, uid).map(|d| d.join("session.json"))
}

fn load_index(data_dir: &Path) -> AccountsIndex {
    let path = index_path(data_dir);
    std::fs::read(&path)
        .ok()
        .and_then(|raw| serde_json::from_slice::<AccountsIndex>(&raw).ok())
        .unwrap_or_default()
}

fn save_index(data_dir: &Path, idx: &AccountsIndex) -> Result<(), String> {
    use std::io::Write as _;

    std::fs::create_dir_all(data_dir).map_err(|e| e.to_string())?;
    let path = index_path(data_dir);
    let nonce = vault::random_bytes::<6>()
        .map(|b| vault::encode_hex(&b))
        .unwrap_or_else(|_| "tmp".to_string());
    let tmp = data_dir.join(format!("{ACCOUNTS_INDEX_FILE}.{nonce}.tmp"));
    let raw = serde_json::to_vec_pretty(idx).map_err(|e| e.to_string())?;
    let mut opts = std::fs::OpenOptions::new();
    opts.create(true).write(true).truncate(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt as _;
        opts.mode(0o600);
    }
    let mut f = opts.open(&tmp).map_err(|e| e.to_string())?;
    f.write_all(&raw).map_err(|e| e.to_string())?;
    let _ = f.sync_all();
    drop(f);
    // Trên Windows `rename` có thể báo lỗi nếu tệp đích tồn tại ở một số ngữ cảnh; thử rename trước rồi fallback.
    if std::fs::rename(&tmp, &path).is_err() {
        let _ = std::fs::remove_file(&path);
        std::fs::rename(&tmp, &path).map_err(|e| {
            let _ = std::fs::remove_file(&tmp);
            e.to_string()
        })?;
    }
    vault::set_file_mode_0600(&path);
    Ok(())
}

fn copy_file_atomic(src: &Path, dst: &Path) -> Result<(), String> {
    if let Some(parent) = dst.parent() {
        std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    let nonce = vault::random_bytes::<6>()
        .map(|b| vault::encode_hex(&b))
        .unwrap_or_else(|_| "tmp".to_string());
    let tmp = dst.with_extension(format!("{nonce}.tmp"));
    std::fs::copy(src, &tmp).map_err(|e| e.to_string())?;
    if std::fs::rename(&tmp, dst).is_err() {
        let _ = std::fs::remove_file(dst);
        std::fs::rename(&tmp, dst).map_err(|e| {
            let _ = std::fs::remove_file(&tmp);
            e.to_string()
        })?;
    }
    vault::set_file_mode_0600(dst);
    Ok(())
}

/// Đồng bộ bản sao `session.json` của tài khoản `uid` vào `accounts/<uid>/session.json`
/// và cập nhật `accounts_index.json` (giữ nguyên mã PIN đã thiết lập nếu có).
pub fn sync_active_session_to_store(data_dir: &Path, uid: &str) -> Result<(), String> {
    let uid = uid.trim();
    if uid.is_empty() {
        return Ok(());
    }
    let root_sess = session_path(data_dir);
    if root_sess.is_file() {
        if let Some(acct_sess) = account_session_path(data_dir, uid) {
            copy_file_atomic(&root_sess, &acct_sess)?;
        }
    }
    let mut idx = load_index(data_dir);
    idx.active_uid = uid.to_string();
    let ts = now_ms();
    if let Some(entry) = idx.accounts.iter_mut().find(|a| a.uid == uid) {
        entry.last_used_ms = ts;
    } else {
        idx.accounts.push(SavedAccountEntry {
            uid: uid.to_string(),
            name: String::new(),
            avatar: String::new(),
            last_used_ms: ts,
            pin_salt: None,
            pin_hash: None,
        });
    }
    save_index(data_dir, &idx)
}

/// Cập nhật tên hiển thị & ảnh đại diện cho tài khoản `uid` trong `accounts_index.json`.
pub fn update_account_profile(
    data_dir: &Path,
    uid: &str,
    name: &str,
    avatar: &str,
) -> Result<(), String> {
    let uid = uid.trim();
    if uid.is_empty() {
        return Ok(());
    }
    let mut idx = load_index(data_dir);
    let ts = now_ms();
    let name_clean = name.trim();
    let avatar_clean = avatar.trim();
    if let Some(entry) = idx.accounts.iter_mut().find(|a| a.uid == uid) {
        if !name_clean.is_empty() {
            entry.name = name_clean.to_string();
        }
        if !avatar_clean.is_empty() {
            entry.avatar = avatar_clean.to_string();
        }
        entry.last_used_ms = ts;
    } else {
        // Nếu chưa có trong index nhưng có session.json hợp lệ, đồng bộ luôn.
        let _ = sync_active_session_to_store(data_dir, uid);
        idx = load_index(data_dir);
        if let Some(entry) = idx.accounts.iter_mut().find(|a| a.uid == uid) {
            if !name_clean.is_empty() {
                entry.name = name_clean.to_string();
            }
            if !avatar_clean.is_empty() {
                entry.avatar = avatar_clean.to_string();
            }
        }
    }
    save_index(data_dir, &idx)
}

/// Liệt kê các tài khoản đã lưu (tự động migrate phiên đơn cũ nếu có `session.json` ở gốc).
pub fn list_saved_accounts(data_dir: &Path, active_uid: Option<&str>) -> Vec<AccountSummary> {
    if let Some(root_uid) = crate::session::peek_session_uid(data_dir) {
        let acct_sess_missing = account_session_path(data_dir, &root_uid)
            .map(|p| !p.is_file())
            .unwrap_or(false);
        let idx_check = load_index(data_dir);
        let not_indexed = !idx_check.accounts.iter().any(|a| a.uid == root_uid);
        if acct_sess_missing || not_indexed {
            let _ = sync_active_session_to_store(data_dir, &root_uid);
        }
    }

    let idx = load_index(data_dir);
    let current = active_uid
        .map(str::trim)
        .filter(|u| !u.is_empty())
        .or_else(|| {
            let a = idx.active_uid.trim();
            if a.is_empty() {
                None
            } else {
                Some(a)
            }
        });

    let mut out: Vec<AccountSummary> = idx
        .accounts
        .into_iter()
        .filter(|a| {
            account_session_path(data_dir, &a.uid)
                .map(|p| p.is_file())
                .unwrap_or(false)
                || current == Some(a.uid.as_str())
        })
        .map(|a| AccountSummary {
            active: current == Some(a.uid.as_str()),
            has_pin: a
                .pin_hash
                .as_deref()
                .is_some_and(|h| !h.trim().is_empty())
                && a.pin_salt
                    .as_deref()
                    .is_some_and(|s| !s.trim().is_empty()),
            uid: a.uid,
            name: a.name,
            avatar: a.avatar,
            last_used_ms: a.last_used_ms,
        })
        .collect();

    // Tài khoản đang dùng lên đầu, sau đó sắp xếp theo lần dùng gần nhất.
    out.sort_by(|a, b| {
        b.active
            .cmp(&a.active)
            .then_with(|| b.last_used_ms.cmp(&a.last_used_ms))
            .then_with(|| a.uid.cmp(&b.uid))
    });
    out
}

/// Đặt hoặc đổi mã PIN 6 chữ số riêng cho tài khoản `uid`.
pub fn set_account_pin(
    data_dir: &Path,
    uid: &str,
    current_pin: Option<&str>,
    new_pin: &str,
) -> Result<(), String> {
    let uid = uid.trim();
    if uid.is_empty() {
        return Err("Tài khoản không hợp lệ".into());
    }
    let new_pin = new_pin.trim();
    if !valid_pin(new_pin) {
        return Err(format!(
            "Mã PIN phải gồm đúng {ACCOUNT_PIN_DIGITS} chữ số (0-9)"
        ));
    }
    let mut idx = load_index(data_dir);
    let Some(entry) = idx.accounts.iter_mut().find(|a| a.uid == uid) else {
        return Err("Không tìm thấy tài khoản trong danh sách đã lưu".into());
    };
    if let (Some(salt), Some(hash)) = (entry.pin_salt.as_deref(), entry.pin_hash.as_deref()) {
        if !salt.is_empty() && !hash.is_empty() {
            let cur = current_pin.unwrap_or("").trim();
            let (matched, _) = vault::verify_pin_hash(salt, hash, cur);
            if !matched {
                return Err("Mã PIN hiện tại không đúng".into());
            }
        }
    }
    let (salt, hash) = vault::hash_pin_argon2id(new_pin)?;
    entry.pin_salt = Some(salt);
    entry.pin_hash = Some(hash);
    save_index(data_dir, &idx)
}

/// Xác thực mã PIN của tài khoản đích `uid` trước khi chuyển sang:
/// - Nếu tài khoản đã có mã PIN: bắt buộc khớp Argon2id.
/// - Nếu tài khoản chưa đặt mã PIN (lần đầu dùng đa tài khoản): bắt buộc nhập PIN 6 số để thiết lập ngay.
pub fn verify_or_init_account_pin(data_dir: &Path, uid: &str, pin: &str) -> Result<(), String> {
    let uid = uid.trim();
    let pin = pin.trim();
    if !valid_pin(pin) {
        return Err(format!(
            "Vui lòng nhập mã PIN gồm đúng {ACCOUNT_PIN_DIGITS} chữ số"
        ));
    }
    let mut idx = load_index(data_dir);
    let Some(entry) = idx.accounts.iter_mut().find(|a| a.uid == uid) else {
        return Err("Không tìm thấy tài khoản đích".into());
    };
    match (entry.pin_salt.as_deref(), entry.pin_hash.as_deref()) {
        (Some(salt), Some(hash)) if !salt.is_empty() && !hash.is_empty() => {
            let (matched, _) = vault::verify_pin_hash(salt, hash, pin);
            if !matched {
                return Err("Mã PIN của tài khoản này không đúng".into());
            }
            Ok(())
        }
        _ => {
            let (salt, hash) = vault::hash_pin_argon2id(pin)?;
            entry.pin_salt = Some(salt);
            entry.pin_hash = Some(hash);
            save_index(data_dir, &idx)
        }
    }
}

/// Kích hoạt `accounts/<target_uid>/session.json` làm `session.json` hiện hành.
pub fn activate_account_session_file(data_dir: &Path, target_uid: &str) -> Result<(), String> {
    let target_uid = target_uid.trim();
    let src = account_session_path(data_dir, target_uid)
        .ok_or_else(|| "UID tài khoản không hợp lệ".to_string())?;
    if !src.is_file() {
        return Err("Tài khoản này chưa có phiên đăng nhập đã lưu — cần quét QR lại".into());
    }
    let dst = session_path(data_dir);
    copy_file_atomic(&src, &dst)?;
    let mut idx = load_index(data_dir);
    idx.active_uid = target_uid.to_string();
    let ts = now_ms();
    if let Some(entry) = idx.accounts.iter_mut().find(|a| a.uid == target_uid) {
        entry.last_used_ms = ts;
    }
    save_index(data_dir, &idx)
}

/// Xoá phiên đã lưu của `uid` khỏi `accounts_index.json` và xoá `accounts/<uid>/session.json`.
pub fn remove_account_entry(data_dir: &Path, uid: &str) -> Result<(), String> {
    let uid = uid.trim();
    if uid.is_empty() {
        return Ok(());
    }
    if let Some(acct_sess) = account_session_path(data_dir, uid) {
        let _ = std::fs::remove_file(acct_sess);
    }
    let mut idx = load_index(data_dir);
    idx.accounts.retain(|a| a.uid != uid);
    if idx.active_uid == uid {
        idx.active_uid.clear();
    }
    save_index(data_dir, &idx)
}

impl AppCore {
    /// Trả danh sách tài khoản đã lưu trên máy kèm trạng thái active & có PIN.
    pub fn list_saved_accounts(&self) -> Vec<AccountSummary> {
        let active = self.current_uid();
        list_saved_accounts(&self.data_dir, active.as_deref())
    }

    /// Cập nhật tên & ảnh đại diện của tài khoản vào `accounts_index.json`.
    pub fn update_saved_account_profile(&self, uid: &str, name: &str, avatar: &str) {
        let _ = update_account_profile(&self.data_dir, uid, name, avatar);
    }

    /// Đặt hoặc đổi mã PIN 6 chữ số riêng cho tài khoản `uid`.
    pub fn set_saved_account_pin(
        &self,
        uid: &str,
        current_pin: Option<&str>,
        new_pin: &str,
    ) -> Result<(), String> {
        set_account_pin(&self.data_dir, uid, current_pin, new_pin)
    }

    /// Dừng sạch phiên hiện tại trong RAM mà KHÔNG gọi `logout_server()` và KHÔNG xoá `accounts/<uid>/session.json`.
    async fn suspend_current_session_in_ram(&self) -> Result<(), String> {
        self.set_cancel(true);
        let _ = self.call.hangup();
        crate::group_engine::force_stop(self);
        crate::sync::reset_state(self);
        self.db.interrupt_all();
        self.bump_session_gen();
        self.stop_live();
        self.next_qr_generation();
        self.clear_session_state()?;
        let db_close = self.db.clone();
        tokio::task::spawn_blocking(move || db_close.switch_to_empty())
            .await
            .unwrap_or_else(|e| Err(e.to_string()))
    }

    /// Chuyển sang tài khoản `target_uid` sau khi xác thực mã PIN 6 số riêng của tài khoản đó.
    pub async fn switch_account(&self, target_uid: &str, pin: &str) -> Result<Value, String> {
        let target_uid = target_uid.trim().to_string();
        if target_uid.is_empty() {
            return Err("Tài khoản đích không hợp lệ".into());
        }
        if self.current_uid().as_deref() == Some(target_uid.as_str()) {
            return Ok(serde_json::json!({"logged_in": true, "uid": target_uid}));
        }

        // 1. Xác thực (hoặc khởi tạo lần đầu) mã PIN Argon2id trên luồng blocking để không chặn UI.
        let data_dir = self.data_dir.clone();
        let uid_verify = target_uid.clone();
        let pin_owned = pin.to_string();
        tokio::task::spawn_blocking(move || {
            verify_or_init_account_pin(&data_dir, &uid_verify, &pin_owned)
        })
        .await
        .map_err(|e| e.to_string())??;

        self.switch_account_internal(&target_uid).await
    }

    /// Khôi phục lại tài khoản trước đó khi người dùng bấm "Huỷ / Quay lại" ở màn hình Thêm tài khoản.
    pub async fn restore_account_without_pin(&self, target_uid: &str) -> Result<Value, String> {
        let target_uid = target_uid.trim();
        if target_uid.is_empty() {
            return Err("Không có tài khoản trước đó để quay lại".into());
        }
        self.switch_account_internal(target_uid).await
    }

    async fn switch_account_internal(&self, target_uid: &str) -> Result<Value, String> {
        // Lưu chắc chắn bản sao phiên đang hoạt động trước khi rời đi.
        if let Some(cur_uid) = self.current_uid() {
            let _ = sync_active_session_to_store(&self.data_dir, &cur_uid);
        }

        self.suspend_current_session_in_ram().await?;

        let data_dir = self.data_dir.clone();
        let target_owned = target_uid.to_string();
        tokio::task::spawn_blocking(move || activate_account_session_file(&data_dir, &target_owned))
            .await
            .map_err(|e| e.to_string())??;

        self.set_cancel(false);
        let status = self.session_status().await;
        if status
            .get("logged_in")
            .and_then(|v| v.as_bool())
            .unwrap_or(false)
        {
            Ok(status)
        } else {
            Err("Phiên của tài khoản này đã hết hạn — hãy đăng nhập lại bằng mã QR".into())
        }
    }

    /// Tạm dừng tài khoản hiện tại (vẫn giữ nguyên phiên đã lưu) để mở màn hình QR đăng nhập thêm tài khoản mới.
    /// Trả về `uid` của tài khoản trước đó để UI cho phép bấm "Quay lại".
    pub async fn begin_add_account(&self) -> Result<Option<String>, String> {
        let prev_uid = self.current_uid();
        if let Some(ref uid) = prev_uid {
            let _ = sync_active_session_to_store(&self.data_dir, uid);
        }
        self.suspend_current_session_in_ram().await?;
        self.set_cancel(false);
        Ok(prev_uid)
    }

    /// Gỡ một tài khoản phụ khỏi danh sách đã lưu (tuỳ chọn `wipe` xoá toàn bộ dữ liệu DB/ảnh/tệp của riêng tài khoản đó).
    pub async fn remove_saved_account(&self, target_uid: &str, wipe: bool) -> Result<(), String> {
        let target_uid = target_uid.trim().to_string();
        if target_uid.is_empty() {
            return Err("Tài khoản không hợp lệ".into());
        }
        if self.current_uid().as_deref() == Some(target_uid.as_str()) {
            return self.logout(wipe).await;
        }
        let data_dir = self.data_dir.clone();
        tokio::task::spawn_blocking(move || {
            remove_account_entry(&data_dir, &target_uid)?;
            if wipe {
                let accounts_root = data_dir.join("accounts");
                if let Some(acct_dir) = account_data_dir_for(&data_dir, &target_uid) {
                    if acct_dir != data_dir && acct_dir.starts_with(&accounts_root) {
                        remove_dir_windows_safe(&acct_dir, &accounts_root)?;
                    }
                }
            }
            Ok::<(), String>(())
        })
        .await
        .map_err(|e| e.to_string())?
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};

    fn tmp_dir(tag: &str) -> PathBuf {
        static SEQ: AtomicU64 = AtomicU64::new(1);
        let n = SEQ.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "dpzalo-accounts-test-{tag}-{}-{n}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn write_dummy_session(dir: &Path, uid: &str) {
        let body = format!(r#"{{"uid":"{uid}","secret_key":"sk_{uid}","cookies":"zpw_sek=c_{uid}"}}"#);
        std::fs::write(session_path(dir), body).unwrap();
    }

    #[test]
    fn migrate_single_session_and_per_account_pins() {
        let dir = tmp_dir("pins");
        write_dummy_session(&dir, "10001");
        let list = list_saved_accounts(&dir, Some("10001"));
        assert_eq!(list.len(), 1);
        assert_eq!(list[0].uid, "10001");
        assert!(list[0].active);
        assert!(!list[0].has_pin);
        assert!(account_session_path(&dir, "10001").unwrap().is_file());

        // Thêm tài khoản thứ 2 và cập nhật tên.
        write_dummy_session(&dir, "20002");
        sync_active_session_to_store(&dir, "20002").unwrap();
        update_account_profile(&dir, "10001", "Tài khoản A", "").unwrap();
        update_account_profile(&dir, "20002", "Tài khoản B", "").unwrap();

        // Đặt mã PIN riêng khác nhau cho từng tài khoản.
        set_account_pin(&dir, "10001", None, "111111").unwrap();
        set_account_pin(&dir, "20002", None, "222222").unwrap();

        // PIN của 10001 không mở được 20002 và ngược lại.
        assert!(verify_or_init_account_pin(&dir, "10001", "111111").is_ok());
        assert!(verify_or_init_account_pin(&dir, "10001", "222222").is_err());
        assert!(verify_or_init_account_pin(&dir, "20002", "222222").is_ok());
        assert!(verify_or_init_account_pin(&dir, "20002", "111111").is_err());

        // Đổi PIN phải khớp PIN cũ.
        assert!(set_account_pin(&dir, "10001", Some("000000"), "333333").is_err());
        assert!(set_account_pin(&dir, "10001", Some("111111"), "333333").is_ok());
        assert!(verify_or_init_account_pin(&dir, "10001", "333333").is_ok());

        // Kích hoạt lại phiên 10001 -> session.json ở gốc phải chứa uid 10001.
        activate_account_session_file(&dir, "10001").unwrap();
        let active_raw = std::fs::read_to_string(session_path(&dir)).unwrap();
        assert!(active_raw.contains(r#""uid":"10001""#));

        // Gỡ tài khoản 20002 -> chỉ còn 10001.
        remove_account_entry(&dir, "20002").unwrap();
        let list2 = list_saved_accounts(&dir, Some("10001"));
        assert_eq!(list2.len(), 1);
        assert_eq!(list2[0].uid, "10001");
        assert!(list2[0].has_pin);

        let _ = std::fs::remove_dir_all(&dir);
    }
}
