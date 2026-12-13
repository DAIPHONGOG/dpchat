//! Khoá giao diện theo hồ sơ Windows, độc lập với PIN ẩn từng cuộc trò chuyện.
use std::fs;
use std::io::{ErrorKind, Write};
use std::path::Path;
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use zalo_app::vault;

pub const INTERVALS: [u8; 4] = [1, 5, 15, 30];
pub const DIGITS: usize = 6;

#[derive(Serialize, Deserialize)]
struct Config {
    salt: String,
    hash: String,
    pub minutes: u8,
}

impl Config {
    fn load(path: &Path) -> Result<Option<Self>, ()> {
        let data = match fs::read(path) {
            Ok(bytes) => bytes,
            Err(e) if e.kind() == ErrorKind::NotFound => return Ok(None),
            Err(_) => return Err(()),
        };
        let cfg: Self = serde_json::from_slice(&data).map_err(|_| ())?;
        let hash = cfg.hash.strip_prefix("argon2id$").ok_or(())?;
        if !INTERVALS.contains(&cfg.minutes)
            || cfg.salt.len() != 32
            || hash.len() != 64
            || !cfg
                .salt
                .bytes()
                .chain(hash.bytes())
                .all(|b| b.is_ascii_hexdigit())
        {
            return Err(());
        }
        Ok(Some(cfg))
    }

    fn create(path: &Path, pin: &str, minutes: u8) -> Result<Self, ()> {
        if !valid_pin(pin) || !INTERVALS.contains(&minutes) || path.try_exists().map_err(|_| ())? {
            return Err(());
        }
        let (salt, hash) = vault::hash_pin_argon2id(pin).map_err(|_| ())?;
        let cfg = Self {
            salt,
            hash,
            minutes,
        };
        let bytes = serde_json::to_vec(&cfg).map_err(|_| ())?;
        fs::create_dir_all(path.parent().ok_or(())?).map_err(|_| ())?;
        let nonce = vault::random_bytes::<8>().map_err(|_| ())?;
        let temp = path.with_extension(format!("{}.tmp", vault::encode_hex(&nonce)));
        let mut file = fs::File::create_new(&temp).map_err(|_| ())?;
        let written = file.write_all(&bytes).and_then(|_| file.sync_all());
        drop(file);
        if written.and_then(|_| fs::rename(&temp, path)).is_err() {
            let _ = fs::remove_file(temp);
            return Err(());
        }
        Ok(cfg)
    }
}

fn valid_pin(pin: &str) -> bool {
    pin.len() == DIGITS && pin.bytes().all(|b| b.is_ascii_digit())
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    Loading,
    Unavailable,
    Ready,
    Create,
    Confirm,
    Disable,
    Unlock,
}

pub struct AppLock {
    pub mode: Mode,
    pub minutes: u8,
    pub enabled: bool,
    pub busy: bool,
    pub input: String,
    first: String,
    pub error: bool,
    pub boot_pending: bool,
    pub closed: bool,
    failures: u8,
    retry_at: Option<Instant>,
    last_input: Instant,
}

impl Default for AppLock {
    fn default() -> Self {
        Self {
            mode: Mode::Loading,
            minutes: 5,
            enabled: false,
            busy: false,
            input: String::new(),
            first: String::new(),
            error: false,
            boot_pending: true,
            closed: false,
            failures: 0,
            retry_at: None,
            last_input: Instant::now(),
        }
    }
}

impl AppLock {
    pub fn locked(&self) -> bool {
        matches!(self.mode, Mode::Loading | Mode::Unavailable | Mode::Unlock)
    }

    pub fn enter(&mut self, mode: Mode) {
        self.mode = mode;
        self.error = false;
        self.first.clear();
        self.input.clear();
        self.last_input = Instant::now();
    }

    pub fn activity(&mut self) {
        if !self.due() {
            self.last_input = Instant::now();
        }
    }

    pub fn due(&self) -> bool {
        self.enabled
            && !self.locked()
            && self.last_input.elapsed() >= Duration::from_secs(self.minutes as u64 * 60)
    }

    pub fn cooling_down(&self) -> bool {
        self.retry_at.is_some_and(|t| Instant::now() < t)
    }

    pub fn expire_cooldown(&mut self) -> bool {
        if self.retry_at.is_some() && !self.cooling_down() {
            self.retry_at = None;
            self.error = false;
            return true;
        }
        false
    }

    pub fn begin(&mut self) -> Option<(Mode, String, u8)> {
        if self.busy || self.cooling_down() || self.mode == Mode::Ready {
            return None;
        }
        if !matches!(self.mode, Mode::Loading | Mode::Unavailable) && self.input.len() != DIGITS {
            return None;
        }
        let input = std::mem::take(&mut self.input);
        if self.mode == Mode::Create {
            self.enter(Mode::Confirm);
            self.first = input;
            return None;
        }
        if self.mode == Mode::Confirm && std::mem::take(&mut self.first) != input {
            self.enter(Mode::Create);
            self.error = true;
            return None;
        }
        self.busy = true;
        self.closed = false;
        Some((self.mode, input, self.minutes))
    }

    pub fn finish(&mut self, result: Outcome) {
        self.busy = false;
        match result {
            Outcome::Ready(None) if self.enabled && self.mode == Mode::Unavailable => {
                self.enter(Mode::Unavailable);
            }
            Outcome::Ready(minutes) => {
                self.enabled = minutes.is_some();
                if let Some(m) = minutes {
                    self.minutes = m;
                }
                self.failures = 0;
                self.retry_at = None;
                self.enter(if self.enabled && self.closed {
                    Mode::Unlock
                } else {
                    Mode::Ready
                });
            }
            Outcome::Locked(minutes) => {
                self.enabled = true;
                self.minutes = minutes;
                self.enter(Mode::Unlock);
            }
            Outcome::Invalid => {
                self.error = true;
                self.failures += 1;
                if self.failures >= 5 {
                    self.failures = 0;
                    self.retry_at = Some(Instant::now() + Duration::from_secs(30));
                }
            }
            Outcome::StorageError => {
                if self.locked() {
                    self.enter(Mode::Unavailable);
                } else {
                    self.enter(if self.enabled {
                        Mode::Disable
                    } else {
                        Mode::Create
                    });
                    self.error = true;
                }
            }
        }
    }
}

pub enum Outcome {
    Ready(Option<u8>),
    Locked(u8),
    Invalid,
    StorageError,
}

pub fn run(mode: Mode, input: String, minutes: u8) -> Outcome {
    let Ok(dir) = zalo_app::default_data_dir() else {
        return Outcome::StorageError;
    };
    perform(&dir.join("app-lock.json"), mode, &input, minutes).unwrap_or(Outcome::StorageError)
}

fn perform(path: &Path, mode: Mode, pin: &str, minutes: u8) -> Result<Outcome, ()> {
    if mode == Mode::Confirm {
        let cfg = Config::create(path, pin, minutes)?;
        return Ok(Outcome::Ready(Some(cfg.minutes)));
    }
    let saved = Config::load(path)?;
    if matches!(mode, Mode::Loading | Mode::Unavailable) {
        return Ok(match saved {
            Some(cfg) => Outcome::Locked(cfg.minutes),
            None => Outcome::Ready(None),
        });
    }
    if !matches!(mode, Mode::Unlock | Mode::Disable) {
        return Err(());
    }
    let cfg = saved.ok_or(())?;
    if !valid_pin(pin) || !vault::verify_pin_hash(&cfg.salt, &cfg.hash, pin).0 {
        return Ok(Outcome::Invalid);
    }
    if mode == Mode::Disable {
        fs::remove_file(path).map_err(|_| ())?;
        Ok(Outcome::Ready(None))
    } else {
        Ok(Outcome::Ready(Some(cfg.minutes)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_path() -> std::path::PathBuf {
        std::env::temp_dir()
            .join(format!(
                "zalux-pin-{}",
                vault::encode_hex(&vault::random_bytes::<12>().unwrap())
            ))
            .join("app-lock.json")
    }

    #[test]
    fn pin_roundtrip_requires_old_pin_to_disable() {
        let path = test_path();
        assert!(matches!(
            perform(&path, Mode::Loading, "", 5),
            Ok(Outcome::Ready(None))
        ));
        assert!(matches!(
            perform(&path, Mode::Confirm, "012345", 15),
            Ok(Outcome::Ready(Some(15)))
        ));
        let data = fs::read_to_string(&path).unwrap();
        let json: serde_json::Value = serde_json::from_str(&data).unwrap();
        assert_eq!(json.as_object().unwrap().len(), 3);
        assert!(json["hash"].as_str().unwrap().starts_with("argon2id$"));
        assert!(matches!(
            perform(&path, Mode::Loading, "", 5),
            Ok(Outcome::Locked(15))
        ));
        assert!(perform(&path, Mode::Confirm, "123456", 1).is_err());
        for mode in [Mode::Disable, Mode::Unlock] {
            assert!(matches!(
                perform(&path, mode, "654321", 1),
                Ok(Outcome::Invalid)
            ));
            assert_eq!(fs::read_to_string(&path).unwrap(), data);
        }
        assert!(matches!(
            perform(&path, Mode::Unlock, "012345", 1),
            Ok(Outcome::Ready(Some(15)))
        ));
        assert!(matches!(
            perform(&path, Mode::Disable, "012345", 1),
            Ok(Outcome::Ready(None))
        ));
        assert!(!path.exists());
        fs::remove_dir(path.parent().unwrap()).unwrap();
    }

    #[test]
    fn reject_broken_storage_and_invalid_setup() {
        let path = test_path();
        for bad in ["", "12345", "12345a", " 12345", "1234567"] {
            assert!(perform(&path, Mode::Confirm, bad, 5).is_err());
        }
        assert!(perform(&path, Mode::Confirm, "987654", 0).is_err());
        assert!(perform(&path, Mode::Unlock, "987654", 5).is_err());
        fs::create_dir_all(&path).unwrap();
        assert!(Config::load(&path).is_err());
        fs::remove_dir(&path).unwrap();
        for bad in ["{", r#"{"salt":"x","hash":"legacy","minutes":5}"#] {
            fs::write(&path, bad).unwrap();
            assert!(perform(&path, Mode::Loading, "", 5).is_err());
        }
        fs::remove_file(&path).unwrap();
        fs::remove_dir(path.parent().unwrap()).unwrap();
    }

    #[test]
    fn locked_until_read_and_verified_and_close_overrides_late_unlock() {
        let mut lock = AppLock::default();
        assert!(lock.locked() && lock.boot_pending);
        lock.finish(Outcome::StorageError);
        assert!(lock.locked());
        lock.finish(Outcome::Locked(5));
        lock.finish(Outcome::StorageError);
        lock.finish(Outcome::Ready(None));
        assert!(lock.locked());
        lock.closed = true;
        lock.finish(Outcome::Ready(Some(5)));
        assert!(lock.locked());
        lock.closed = false;
        lock.finish(Outcome::Ready(Some(5)));
        assert!(!lock.locked());
    }

    #[test]
    fn setup_requires_two_matching_entries_and_blocks_double_submit() {
        let mut lock = AppLock::default();
        assert!(matches!(lock.begin(), Some((Mode::Loading, _, _))));
        assert!(lock.locked() && lock.busy);
        lock.finish(Outcome::Ready(None));
        lock.enter(Mode::Create);
        lock.input = "123".into();
        assert!(lock.begin().is_none() && lock.mode == Mode::Create);
        lock.input = "123456".into();
        assert!(lock.begin().is_none() && lock.mode == Mode::Confirm);
        lock.input = "999999".into();
        assert!(lock.begin().is_none() && lock.mode == Mode::Create);
        assert!(lock.error && lock.first.is_empty() && lock.input.is_empty());
        lock.input = "123456".into();
        assert!(lock.begin().is_none());
        lock.input = "123456".into();
        assert!(matches!(lock.begin(), Some((Mode::Confirm, _, 5))));
        assert!(lock.busy && lock.first.is_empty() && lock.input.is_empty());
        assert!(lock.begin().is_none());
    }

    #[test]
    fn inactivity_and_failed_attempts() {
        let mut lock = AppLock::default();
        lock.finish(Outcome::Ready(Some(1)));
        lock.last_input -= Duration::from_secs(60);
        assert!(lock.due());
        lock.activity();
        assert!(lock.due(), "a late input must not undo a timeout");
        lock.enter(Mode::Ready);
        lock.activity();
        assert!(!lock.due());
        lock.enter(Mode::Unlock);
        for _ in 0..5 {
            lock.finish(Outcome::Invalid);
        }
        assert!(lock.cooling_down());
        lock.input = "123456".into();
        assert!(lock.begin().is_none());
        lock.enter(Mode::Unlock);
        assert!(lock.cooling_down());
        lock.retry_at = Some(Instant::now() - Duration::from_secs(1));
        assert!(lock.expire_cooldown());
        assert!(lock.locked() && !lock.cooling_down());
    }
}
