//! Quản lý đa tài khoản Telegram độc lập với mã PIN 6 số riêng (PBKDF2-HMAC-SHA256 100.000 vòng).
//! - Tài khoản đang có sẵn ở `<data_dir>/platforms/telegram/` được giữ nguyên tại `dir_rel = "."`
//!   để không làm mất phiên đăng nhập hay dữ liệu hiện tại.
//! - Các tài khoản Telegram bổ sung được cách ly hoàn toàn tại `<data_dir>/platforms/telegram/accounts/slot_<ts>/`
//!   và dùng chung tệp `telegram-api.json` (API_ID / API_HASH) ở `<data_dir>`.

use std::num::NonZeroU32;
use std::path::{Path, PathBuf};

use base64::Engine as _;
use ring::pbkdf2;
use ring::rand::{SecureRandom, SystemRandom};
use serde::{Deserialize, Serialize};

use crate::db::TelegramProfile;

const ACCOUNTS_FILE: &str = "accounts.json";
const PBKDF2_ITERS: u32 = 100_000;

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
struct TelegramAccountRecord {
    user_id: i64,
    name: String,
    username: String,
    phone: String,
    dir_rel: String,
    #[serde(default)]
    pin_salt_b64: String,
    #[serde(default)]
    pin_hash_b64: String,
    #[serde(default)]
    last_used: i64,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
struct TelegramAccountsStore {
    #[serde(default)]
    active_user_id: i64,
    #[serde(default)]
    accounts: Vec<TelegramAccountRecord>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct TelegramAccountSummary {
    pub user_id: i64,
    pub name: String,
    pub username: String,
    pub phone: String,
    pub has_pin: bool,
    pub is_active: bool,
}

pub fn valid_pin(pin: &str) -> bool {
    let t = pin.trim();
    t.len() == 6 && t.bytes().all(|b| b.is_ascii_digit())
}

fn store_path(base_tg_dir: &Path) -> PathBuf {
    base_tg_dir.join(ACCOUNTS_FILE)
}

fn load_store(base_tg_dir: &Path) -> TelegramAccountsStore {
    let p = store_path(base_tg_dir);
    std::fs::read_to_string(&p)
        .ok()
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_default()
}

fn save_store(base_tg_dir: &Path, store: &TelegramAccountsStore) -> Result<(), String> {
    std::fs::create_dir_all(base_tg_dir)
        .map_err(|e| format!("Không tạo được thư mục Telegram: {e}"))?;
    let json = serde_json::to_string_pretty(store)
        .map_err(|e| format!("Lỗi tuần tự hoá accounts.json Telegram: {e}"))?;
    let tmp = base_tg_dir.join("accounts.json.tmp");
    let dst = store_path(base_tg_dir);
    std::fs::write(&tmp, json).map_err(|e| format!("Lỗi ghi accounts.json Telegram: {e}"))?;
    let _ = std::fs::remove_file(&dst);
    std::fs::rename(&tmp, &dst).map_err(|e| format!("Lỗi lưu accounts.json Telegram: {e}"))
}

fn hash_pin(pin: &str) -> Result<(String, String), String> {
    let rng = SystemRandom::new();
    let mut salt = [0u8; 16];
    rng.fill(&mut salt)
        .map_err(|_| "Lỗi sinh salt cho mã PIN Telegram".to_string())?;
    let mut out = [0u8; 32];
    pbkdf2::derive(
        pbkdf2::PBKDF2_HMAC_SHA256,
        NonZeroU32::new(PBKDF2_ITERS).unwrap(),
        &salt,
        pin.trim().as_bytes(),
        &mut out,
    );
    Ok((
        base64::engine::general_purpose::STANDARD.encode(salt),
        base64::engine::general_purpose::STANDARD.encode(out),
    ))
}

fn verify_pin_hash(pin: &str, salt_b64: &str, hash_b64: &str) -> bool {
    let Ok(salt) = base64::engine::general_purpose::STANDARD.decode(salt_b64.trim()) else {
        return false;
    };
    let Ok(expected) = base64::engine::general_purpose::STANDARD.decode(hash_b64.trim()) else {
        return false;
    };
    pbkdf2::verify(
        pbkdf2::PBKDF2_HMAC_SHA256,
        NonZeroU32::new(PBKDF2_ITERS).unwrap(),
        &salt,
        pin.trim().as_bytes(),
        &expected,
    )
    .is_ok()
}

/// Trả về thư mục dữ liệu đang hoạt động của Telegram (`<base>` hoặc `<base>/accounts/<slot>`).
pub fn active_account_dir(base_tg_dir: &Path) -> PathBuf {
    let store = load_store(base_tg_dir);
    if store.active_user_id != 0 {
        if let Some(rec) = store
            .accounts
            .iter()
            .find(|a| a.user_id == store.active_user_id)
        {
            if rec.dir_rel == "." || rec.dir_rel.is_empty() {
                return base_tg_dir.to_path_buf();
            }
            return base_tg_dir.join(&rec.dir_rel);
        }
    }
    base_tg_dir.to_path_buf()
}

/// Đăng ký hoặc cập nhật hồ sơ tài khoản Telegram vào `accounts.json`.
pub fn register_or_update_account(
    base_tg_dir: &Path,
    account_dir: &Path,
    prof: &TelegramProfile,
    set_active: bool,
) -> Result<(), String> {
    if prof.user_id == 0 {
        return Ok(());
    }
    let mut store = load_store(base_tg_dir);
    let dir_rel = if account_dir == base_tg_dir {
        ".".to_string()
    } else {
        account_dir
            .strip_prefix(base_tg_dir)
            .map(|p| p.to_string_lossy().replace('\\', "/"))
            .unwrap_or_else(|_| format!("accounts/uid_{}", prof.user_id))
    };
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0);
    let disp = prof.display_name();
    if let Some(rec) = store
        .accounts
        .iter_mut()
        .find(|a| a.user_id == prof.user_id)
    {
        if !disp.trim().is_empty() {
            rec.name = disp;
        }
        if !prof.username.trim().is_empty() {
            rec.username = prof.username.clone();
        }
        if !prof.phone.trim().is_empty() {
            rec.phone = prof.phone.clone();
        }
        rec.dir_rel = dir_rel;
        rec.last_used = now;
    } else {
        store.accounts.push(TelegramAccountRecord {
            user_id: prof.user_id,
            name: disp,
            username: prof.username.clone(),
            phone: prof.phone.clone(),
            dir_rel,
            pin_salt_b64: String::new(),
            pin_hash_b64: String::new(),
            last_used: now,
        });
    }
    if set_active || store.active_user_id == 0 {
        store.active_user_id = prof.user_id;
    }
    save_store(base_tg_dir, &store)
}

/// Tạo thư mục cách ly riêng để đăng nhập thêm tài khoản Telegram mới.
pub fn prepare_new_account_dir(base_tg_dir: &Path) -> Result<PathBuf, String> {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0);
    let dir = base_tg_dir.join("accounts").join(format!("slot_{now}"));
    std::fs::create_dir_all(&dir)
        .map_err(|e| format!("Không tạo được thư mục tài khoản Telegram mới: {e}"))?;
    Ok(dir)
}

pub fn list_accounts(base_tg_dir: &Path) -> Vec<TelegramAccountSummary> {
    let store = load_store(base_tg_dir);
    store
        .accounts
        .iter()
        .map(|a| TelegramAccountSummary {
            user_id: a.user_id,
            name: a.name.clone(),
            username: a.username.clone(),
            phone: a.phone.clone(),
            has_pin: !a.pin_hash_b64.is_empty(),
            is_active: a.user_id == store.active_user_id,
        })
        .collect()
}

pub fn set_account_pin(
    base_tg_dir: &Path,
    user_id: i64,
    old_pin: Option<&str>,
    new_pin: &str,
) -> Result<(), String> {
    if !valid_pin(new_pin) {
        return Err("Mã PIN Telegram phải gồm đúng 6 chữ số.".into());
    }
    let mut store = load_store(base_tg_dir);
    let rec = store
        .accounts
        .iter_mut()
        .find(|a| a.user_id == user_id)
        .ok_or_else(|| "Không tìm thấy tài khoản Telegram.".to_string())?;
    if !rec.pin_hash_b64.is_empty() {
        let old = old_pin.unwrap_or("").trim();
        if !verify_pin_hash(old, &rec.pin_salt_b64, &rec.pin_hash_b64) {
            return Err("Mã PIN cũ không đúng.".into());
        }
    }
    let (salt, hash) = hash_pin(new_pin)?;
    rec.pin_salt_b64 = salt;
    rec.pin_hash_b64 = hash;
    save_store(base_tg_dir, &store)
}

/// Xác thực mã PIN (hoặc tự thiết lập PIN lần đầu nếu tài khoản chưa có PIN) và chuyển sang tài khoản đích.
pub fn switch_account_with_pin(
    base_tg_dir: &Path,
    target_user_id: i64,
    pin: &str,
) -> Result<PathBuf, String> {
    if !valid_pin(pin) {
        return Err("Vui lòng nhập đúng mã PIN 6 chữ số.".into());
    }
    let mut store = load_store(base_tg_dir);
    let rec = store
        .accounts
        .iter_mut()
        .find(|a| a.user_id == target_user_id)
        .ok_or_else(|| "Không tìm thấy tài khoản Telegram đích.".to_string())?;
    if rec.pin_hash_b64.is_empty() {
        let (salt, hash) = hash_pin(pin)?;
        rec.pin_salt_b64 = salt;
        rec.pin_hash_b64 = hash;
    } else if !verify_pin_hash(pin, &rec.pin_salt_b64, &rec.pin_hash_b64) {
        return Err("Mã PIN không chính xác.".into());
    }
    let dir = if rec.dir_rel == "." || rec.dir_rel.is_empty() {
        base_tg_dir.to_path_buf()
    } else {
        base_tg_dir.join(&rec.dir_rel)
    };
    store.active_user_id = target_user_id;
    save_store(base_tg_dir, &store)?;
    Ok(dir)
}

pub fn remove_account(base_tg_dir: &Path, user_id: i64) -> Result<(), String> {
    let mut store = load_store(base_tg_dir);
    store.accounts.retain(|a| a.user_id != user_id);
    if store.active_user_id == user_id {
        store.active_user_id = store.accounts.first().map(|a| a.user_id).unwrap_or(0);
    }
    save_store(base_tg_dir, &store)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmp_accounts_dir(tag: &str) -> PathBuf {
        let p = std::env::temp_dir().join(format!(
            "dpchat_tg_acc_{tag}_{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&p);
        std::fs::create_dir_all(&p).unwrap();
        p
    }

    #[test]
    fn telegram_multi_account_pin_set_verify_and_switch() {
        let base = tmp_accounts_dir("pin_switch");
        let p1 = TelegramProfile {
            user_id: 10001,
            first_name: "Phong".into(),
            last_name: "1".into(),
            username: "phong1".into(),
            phone: "+84901".into(),
        };
        let p2 = TelegramProfile {
            user_id: 20002,
            first_name: "Phong".into(),
            last_name: "2".into(),
            username: "phong2".into(),
            phone: "+84902".into(),
        };
        register_or_update_account(&base, &base, &p1, true).unwrap();
        let slot2 = base.join("accounts").join("slot_2");
        std::fs::create_dir_all(&slot2).unwrap();
        register_or_update_account(&base, &slot2, &p2, false).unwrap();

        assert_eq!(list_accounts(&base).len(), 2);
        assert_eq!(active_account_dir(&base), base);

        let d2 = switch_account_with_pin(&base, 20002, "123456").unwrap();
        assert_eq!(d2, slot2);
        assert_eq!(active_account_dir(&base), slot2);

        set_account_pin(&base, 10001, None, "654321").unwrap();
        assert!(switch_account_with_pin(&base, 10001, "000000").is_err());

        let d1 = switch_account_with_pin(&base, 10001, "654321").unwrap();
        assert_eq!(d1, base);
        assert_eq!(active_account_dir(&base), base);

        let _ = std::fs::remove_dir_all(&base);
    }
}
