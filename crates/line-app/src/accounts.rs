//! Quản lý đa tài khoản LINE độc lập với mã PIN 6 số riêng (PBKDF2-HMAC-SHA256 100.000 vòng).
//! - Tài khoản đang có sẵn ở `<data_dir>/platforms/line/` được giữ nguyên tại `dir_rel = "."` để không làm mất dữ liệu hiện tại.
//! - Các tài khoản LINE bổ sung được cách ly hoàn toàn tại `<data_dir>/platforms/line/accounts/<mid>/`.

use std::num::NonZeroU32;
use std::path::{Path, PathBuf};

use base64::Engine as _;
use ring::pbkdf2;
use ring::rand::{SecureRandom, SystemRandom};
use serde::{Deserialize, Serialize};

const ACCOUNTS_FILE: &str = "accounts.json";
const PBKDF2_ITERS: u32 = 100_000;

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
struct LineAccountRecord {
    mid: String,
    name: String,
    avatar: String,
    dir_rel: String,
    #[serde(default)]
    pin_salt_b64: String,
    #[serde(default)]
    pin_hash_b64: String,
    #[serde(default)]
    last_used: i64,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
struct LineAccountsStore {
    #[serde(default)]
    active_mid: String,
    #[serde(default)]
    accounts: Vec<LineAccountRecord>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct LineAccountSummary {
    pub mid: String,
    pub name: String,
    pub avatar: String,
    pub has_pin: bool,
    pub is_active: bool,
}

pub fn valid_pin(pin: &str) -> bool {
    let t = pin.trim();
    t.len() == 6 && t.bytes().all(|b| b.is_ascii_digit())
}

fn store_path(base_line_dir: &Path) -> PathBuf {
    base_line_dir.join(ACCOUNTS_FILE)
}

fn load_store(base_line_dir: &Path) -> LineAccountsStore {
    let p = store_path(base_line_dir);
    std::fs::read_to_string(&p)
        .ok()
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_default()
}

fn save_store(base_line_dir: &Path, store: &LineAccountsStore) -> Result<(), String> {
    std::fs::create_dir_all(base_line_dir)
        .map_err(|e| format!("Không tạo được thư mục LINE: {e}"))?;
    let json = serde_json::to_string_pretty(store)
        .map_err(|e| format!("Lỗi tuần tự hoá accounts.json LINE: {e}"))?;
    let tmp = base_line_dir.join("accounts.json.tmp");
    let dst = store_path(base_line_dir);
    std::fs::write(&tmp, json).map_err(|e| format!("Lỗi ghi accounts.json LINE: {e}"))?;
    let _ = std::fs::remove_file(&dst);
    std::fs::rename(&tmp, &dst).map_err(|e| format!("Lỗi lưu accounts.json LINE: {e}"))
}

fn hash_pin(pin: &str) -> Result<(String, String), String> {
    let rng = SystemRandom::new();
    let mut salt = [0u8; 16];
    rng.fill(&mut salt)
        .map_err(|_| "Lỗi sinh salt cho mã PIN LINE".to_string())?;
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

fn safe_mid_dir(mid: &str) -> String {
    let clean: String = mid
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '_' || *c == '-')
        .take(64)
        .collect();
    if clean.is_empty() {
        "account".into()
    } else {
        clean
    }
}

/// Trả về thư mục dữ liệu đang hoạt động của LINE (`<base>` cho tài khoản gốc hoặc `<base>/accounts/<mid>`).
pub fn active_account_dir(base_line_dir: &Path) -> PathBuf {
    let store = load_store(base_line_dir);
    if !store.active_mid.is_empty() {
        if let Some(rec) = store.accounts.iter().find(|a| a.mid == store.active_mid) {
            if rec.dir_rel == "." || rec.dir_rel.is_empty() {
                return base_line_dir.to_path_buf();
            }
            return base_line_dir.join(&rec.dir_rel);
        }
    }
    base_line_dir.to_path_buf()
}

/// Đăng ký hoặc cập nhật hồ sơ tài khoản LINE vừa đăng nhập vào `accounts.json`.
pub fn register_or_update_account(
    base_line_dir: &Path,
    account_dir: &Path,
    mid: &str,
    name: &str,
    avatar: &str,
    set_active: bool,
) -> Result<(), String> {
    if mid.trim().is_empty() {
        return Ok(());
    }
    let mut store = load_store(base_line_dir);
    let dir_rel = if account_dir == base_line_dir {
        ".".to_string()
    } else {
        account_dir
            .strip_prefix(base_line_dir)
            .map(|p| p.to_string_lossy().replace('\\', "/"))
            .unwrap_or_else(|_| format!("accounts/{}", safe_mid_dir(mid)))
    };
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0);
    if let Some(rec) = store.accounts.iter_mut().find(|a| a.mid == mid) {
        if !name.trim().is_empty() {
            rec.name = name.to_string();
        }
        if !avatar.trim().is_empty() {
            rec.avatar = avatar.to_string();
        }
        rec.dir_rel = dir_rel;
        rec.last_used = now;
    } else {
        store.accounts.push(LineAccountRecord {
            mid: mid.to_string(),
            name: if name.trim().is_empty() {
                mid.to_string()
            } else {
                name.to_string()
            },
            avatar: avatar.to_string(),
            dir_rel,
            pin_salt_b64: String::new(),
            pin_hash_b64: String::new(),
            last_used: now,
        });
    }
    if set_active || store.active_mid.is_empty() {
        store.active_mid = mid.to_string();
    }
    save_store(base_line_dir, &store)
}

/// Tạo thư mục cách ly riêng để đăng nhập thêm tài khoản LINE mới.
pub fn prepare_new_account_dir(base_line_dir: &Path) -> Result<PathBuf, String> {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0);
    let dir = base_line_dir.join("accounts").join(format!("slot_{now}"));
    std::fs::create_dir_all(&dir)
        .map_err(|e| format!("Không tạo được thư mục tài khoản LINE mới: {e}"))?;
    Ok(dir)
}

pub fn list_accounts(base_line_dir: &Path) -> Vec<LineAccountSummary> {
    let store = load_store(base_line_dir);
    store
        .accounts
        .iter()
        .map(|a| LineAccountSummary {
            mid: a.mid.clone(),
            name: a.name.clone(),
            avatar: a.avatar.clone(),
            has_pin: !a.pin_hash_b64.is_empty(),
            is_active: a.mid == store.active_mid,
        })
        .collect()
}

pub fn set_account_pin(
    base_line_dir: &Path,
    mid: &str,
    old_pin: Option<&str>,
    new_pin: &str,
) -> Result<(), String> {
    if !valid_pin(new_pin) {
        return Err("Mã PIN LINE phải gồm đúng 6 chữ số.".into());
    }
    let mut store = load_store(base_line_dir);
    let rec = store
        .accounts
        .iter_mut()
        .find(|a| a.mid == mid)
        .ok_or_else(|| "Không tìm thấy tài khoản LINE.".to_string())?;
    if !rec.pin_hash_b64.is_empty() {
        let old = old_pin.unwrap_or("").trim();
        if !verify_pin_hash(old, &rec.pin_salt_b64, &rec.pin_hash_b64) {
            return Err("Mã PIN cũ không đúng.".into());
        }
    }
    let (salt, hash) = hash_pin(new_pin)?;
    rec.pin_salt_b64 = salt;
    rec.pin_hash_b64 = hash;
    save_store(base_line_dir, &store)
}

/// Xác thực mã PIN (hoặc khởi tạo PIN lần đầu nếu tài khoản chưa đặt PIN) và chuyển sang tài khoản đích.
pub fn switch_account_with_pin(
    base_line_dir: &Path,
    target_mid: &str,
    pin: &str,
) -> Result<PathBuf, String> {
    if !valid_pin(pin) {
        return Err("Vui lòng nhập đúng mã PIN 6 chữ số.".into());
    }
    let mut store = load_store(base_line_dir);
    let rec = store
        .accounts
        .iter_mut()
        .find(|a| a.mid == target_mid)
        .ok_or_else(|| "Không tìm thấy tài khoản LINE đích.".to_string())?;
    if rec.pin_hash_b64.is_empty() {
        let (salt, hash) = hash_pin(pin)?;
        rec.pin_salt_b64 = salt;
        rec.pin_hash_b64 = hash;
    } else if !verify_pin_hash(pin, &rec.pin_salt_b64, &rec.pin_hash_b64) {
        return Err("Mã PIN không chính xác.".into());
    }
    let dir = if rec.dir_rel == "." || rec.dir_rel.is_empty() {
        base_line_dir.to_path_buf()
    } else {
        base_line_dir.join(&rec.dir_rel)
    };
    store.active_mid = target_mid.to_string();
    save_store(base_line_dir, &store)?;
    Ok(dir)
}

pub fn remove_account(base_line_dir: &Path, mid: &str) -> Result<(), String> {
    let mut store = load_store(base_line_dir);
    store.accounts.retain(|a| a.mid != mid);
    if store.active_mid == mid {
        store.active_mid = store
            .accounts
            .first()
            .map(|a| a.mid.clone())
            .unwrap_or_default();
    }
    save_store(base_line_dir, &store)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmp_accounts_dir(tag: &str) -> PathBuf {
        let p = std::env::temp_dir().join(format!(
            "dpzalo_line_acc_{tag}_{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&p);
        std::fs::create_dir_all(&p).unwrap();
        p
    }

    #[test]
    fn line_multi_account_pin_set_verify_and_switch() {
        let base = tmp_accounts_dir("pin_switch");
        register_or_update_account(&base, &base, "u_acc_1", "Phong 1", "", true).unwrap();
        let slot2 = base.join("accounts").join("u_acc_2");
        std::fs::create_dir_all(&slot2).unwrap();
        register_or_update_account(&base, &slot2, "u_acc_2", "Phong 2", "", false).unwrap();

        assert_eq!(list_accounts(&base).len(), 2);
        assert_eq!(active_account_dir(&base), base);

        // Chuyển sang TK 2 với PIN lần đầu (tự khởi tạo PIN 123456)
        let d2 = switch_account_with_pin(&base, "u_acc_2", "123456").unwrap();
        assert_eq!(d2, slot2);
        assert_eq!(active_account_dir(&base), slot2);

        // Đặt PIN cho TK 1 rồi thử sai PIN -> phải từ chối
        set_account_pin(&base, "u_acc_1", None, "654321").unwrap();
        assert!(switch_account_with_pin(&base, "u_acc_1", "000000").is_err());

        // Đúng PIN -> chuyển về TK 1 thành công
        let d1 = switch_account_with_pin(&base, "u_acc_1", "654321").unwrap();
        assert_eq!(d1, base);
        assert_eq!(active_account_dir(&base), base);

        let _ = std::fs::remove_dir_all(&base);
    }
}
