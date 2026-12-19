//! Tích hợp desktop shell (Linux / đa nền tảng): tray (pure DBus SNI),
//! notification (DBus), dock badge (Unity LauncherEntry), âm thanh, và
//! lưu trữ hình học cửa sổ cho giao diện GPUI thuần Rust.

pub mod appicon;
pub mod auth;
pub mod dock_badge;
pub mod notification;
pub mod screenshot;
pub mod single_instance;
pub mod sound;
pub mod voice;
pub mod voice_recorder;
pub mod tray;
pub mod updater;
pub mod window_state;
pub mod zalo_emoji_font;

/// Kênh sự kiện dùng chung của UI (`api::take_events`).
/// Hệ thống gửi `("system-event", payload)` vào kênh này.
pub type EventTx = zalo_app::EventTx;

/// Cờ "đang thoát thật" — phân biệt đóng cửa sổ sang tray vs thoát hẳn app.
static QUITTING: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

pub fn mark_quitting() {
    QUITTING.store(true, std::sync::atomic::Ordering::SeqCst);
}

pub fn is_quitting() -> bool {
    QUITTING.load(std::sync::atomic::Ordering::SeqCst)
}

// ---------------------------------------------------------------------------
// Gate "mở modal" lúc khởi động
// ---------------------------------------------------------------------------

pub const STARTUP_GRACE_MS: i64 = 1_500;

static BOOT_MS: std::sync::atomic::AtomicI64 = std::sync::atomic::AtomicI64::new(0);
static PROCESS_START: std::sync::OnceLock<std::time::Instant> = std::sync::OnceLock::new();

pub(crate) fn unix_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

/// Đánh dấu thời điểm tiến trình bắt đầu chạy ngay đầu `main()` để đo hiệu năng khởi động `[perf]`.
pub fn mark_process_start() {
    let _ = PROCESS_START.get_or_init(std::time::Instant::now);
}

/// Số mili-giây đã trôi qua kể từ lúc tiến trình khởi chạy (`mark_process_start`).
pub fn boot_elapsed_ms() -> u64 {
    PROCESS_START
        .get()
        .map(|t0| t0.elapsed().as_millis() as u64)
        .unwrap_or(0)
}

pub fn note_boot() {
    let _ = PROCESS_START.get_or_init(std::time::Instant::now);
    BOOT_MS.store(unix_ms(), std::sync::atomic::Ordering::SeqCst);
}

pub fn in_startup_grace(boot_ms: i64, now_ms: i64) -> bool {
    if boot_ms <= 0 || now_ms < boot_ms {
        return false;
    }
    now_ms - boot_ms < STARTUP_GRACE_MS
}

pub fn startup_grace_active() -> bool {
    in_startup_grace(BOOT_MS.load(std::sync::atomic::Ordering::SeqCst), unix_ms())
}

const BUNDLED_EMOJI_MAP: &[u8] = include_bytes!("../../ui/assets/emoji-map.json");
const BUNDLED_EMOJI_SPRITE: &[u8] = include_bytes!("../../ui/assets/emoji-sprite.png");

/// Tự động giải nén bộ tài nguyên emoji Zalo (`emoji-map.json` + `emoji-sprite.png`) vào
/// thư mục dữ liệu ứng dụng (`<data_dir>`) nếu chưa tồn tại.
/// Bảo đảm 100% các bản cài đặt sạch trên Windows (Installer / Portable `.exe`), macOS `.app`
/// và Linux (`.AppImage` / `.deb` / `.rpm`) luôn có đầy đủ Emoji Picker và font màu `sbix`
/// mà không phụ thuộc đường dẫn `CARGO_MANIFEST_DIR` hay thư mục repo gốc.
pub fn ensure_bundled_emoji_assets_in(dir: &std::path::Path) {
    let map_path = dir.join("emoji-map.json");
    let sprite_path = dir.join("emoji-sprite.png");
    if map_path.is_file() && sprite_path.is_file() {
        return;
    }
    if std::fs::create_dir_all(dir).is_err() {
        return;
    }
    if !map_path.is_file() {
        let tmp = dir.join("emoji-map.json.tmp");
        if std::fs::write(&tmp, BUNDLED_EMOJI_MAP).is_ok() {
            let _ = std::fs::rename(&tmp, &map_path);
        }
    }
    if !sprite_path.is_file() {
        let tmp = dir.join("emoji-sprite.png.tmp");
        if std::fs::write(&tmp, BUNDLED_EMOJI_SPRITE).is_ok() {
            let _ = std::fs::rename(&tmp, &sprite_path);
        }
    }
}

/// Bộ quản lý tích hợp desktop shell thuần Rust.
pub struct SystemManager;

static WINDOW_FOCUSED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(true);

impl SystemManager {
    /// Khởi tạo notification, sounds, emoji assets, desktop entry (appicon) và system tray.
    pub fn install(event_tx: EventTx) {
        notification::ensure_windows_aumid_registered();
        notification::set_event_tx(event_tx.clone());
        sound::prepare(&sound::sounds_dir());
        ensure_bundled_emoji_assets_in(&window_state::shell_data_dir());
        appicon::ensure_installed();
        tray::install(event_tx);
    }

    /// Tổng unread: cập nhật tray icon badge + DBus Unity LauncherEntry dock badge.
    pub fn set_unread(total: i64) {
        tray::set_unread(total);
        dock_badge::ensure_publisher();
    }

    pub fn tray_available() -> bool {
        tray::tray_available()
    }

    pub fn update_shell_settings(patch: serde_json::Value) -> window_state::ShellSettings {
        window_state::update_settings(&patch)
    }

    pub fn set_window_focused(focused: bool) {
        WINDOW_FOCUSED.store(focused, std::sync::atomic::Ordering::Relaxed);
        tray::set_window_focused(focused);
    }

    pub fn is_window_focused() -> bool {
        WINDOW_FOCUSED.load(std::sync::atomic::Ordering::Relaxed)
    }

    /// Lưu hình học cửa sổ GPUI (logical size & maximized state) — tự bỏ qua nếu là cửa sổ login.
    pub fn save_window_geometry(width: f64, height: f64, maximized: bool) {
        if width < 700.0 || height < 480.0 {
            return;
        }
        let state = window_state::WindowState {
            width: width.round().max(500.0) as u32,
            height: height.round().max(560.0) as u32,
            x: 0,
            y: 0,
            scale: 1.0,
            maximized,
        };
        window_state::save_window_state(&window_state::shell_data_dir(), &state);
    }
}

/// Kế hoạch hình học & nền cửa sổ lúc khởi động (đọc < 1ms trước khi mở cửa sổ GPUI).
#[derive(Clone, Debug)]
pub struct StartupWindowPlan {
    pub has_saved_session: bool,
    pub inner_w: f64,
    pub inner_h: f64,
    pub min_w: f64,
    pub min_h: f64,
    pub maximized: bool,
    pub bg_rgba: (u8, u8, u8, u8),
}

pub fn should_start_hidden(start_minimized: bool, has_session: bool, tray_available: bool) -> bool {
    start_minimized && has_session && tray_available
}

pub fn startup_window_plan() -> StartupWindowPlan {
    let dir = window_state::shell_data_dir();
    let has_zalo_session = std::fs::read_to_string(dir.join("session.json"))
        .ok()
        .and_then(|raw| serde_json::from_str::<serde_json::Value>(&raw).ok())
        .map(|v| {
            let uid = v.get("uid").and_then(|x| x.as_str()).unwrap_or("").trim();
            let cookies = v
                .get("cookies")
                .and_then(|x| x.as_str())
                .unwrap_or("")
                .trim();
            let enc = v
                .get("encrypted_secrets")
                .and_then(|x| x.as_str())
                .unwrap_or("")
                .trim();
            !uid.is_empty() && (!cookies.is_empty() || !enc.is_empty())
        })
        .unwrap_or(false);

    let line_root = dir.join("platforms").join("line");
    let has_line_session = {
        let check_line_sess = |p: std::path::PathBuf| -> bool {
            std::fs::read_to_string(p)
                .ok()
                .and_then(|raw| serde_json::from_str::<serde_json::Value>(&raw).ok())
                .and_then(|v| {
                    v.get("auth_token")
                        .and_then(|x| x.as_str())
                        .map(|s| !s.trim().is_empty())
                })
                .unwrap_or(false)
        };
        if check_line_sess(line_root.join("session.json")) {
            true
        } else {
            // Kiểm tra phiên đang hoạt động trong đa tài khoản LINE (`accounts.json`)
            std::fs::read_to_string(line_root.join("accounts.json"))
                .ok()
                .and_then(|raw| serde_json::from_str::<serde_json::Value>(&raw).ok())
                .and_then(|v| {
                    let active_mid = v.get("active_mid")?.as_str()?.trim().to_string();
                    let accs = v.get("accounts")?.as_array()?;
                    let dir_rel = accs.iter().find_map(|a| {
                        if a.get("mid")?.as_str()?.trim() == active_mid {
                            a.get("dir_rel")?.as_str().map(str::to_string)
                        } else {
                            None
                        }
                    })?;
                    let target = if dir_rel == "." || dir_rel.is_empty() {
                        line_root.join("session.json")
                    } else {
                        line_root.join(dir_rel).join("session.json")
                    };
                    Some(check_line_sess(target))
                })
                .unwrap_or(false)
        }
    };
    let has_saved_session = has_zalo_session || has_line_session;

    let settings = window_state::load_shell_settings(&dir);
    let bg_rgba = if settings.theme == "light" {
        (245, 246, 248, 255)
    } else {
        (7, 10, 16, 255)
    };

    if !has_saved_session {
        return StartupWindowPlan {
            has_saved_session: false,
            inner_w: 400.0,
            inner_h: 640.0,
            min_w: 340.0,
            min_h: 500.0,
            maximized: false,
            bg_rgba,
        };
    }

    let saved = window_state::load_window_state(&dir);
    let (inner_w, inner_h) = if saved.is_chat_layout() {
        let (w, h) = saved.logical_size();
        (w.clamp(500.0, 2560.0), h.clamp(560.0, 1600.0))
    } else {
        (1180.0, 780.0)
    };
    StartupWindowPlan {
        has_saved_session: true,
        inner_w,
        inner_h,
        min_w: 500.0,
        min_h: 560.0,
        maximized: saved.is_chat_layout() && saved.maximized,
        bg_rgba,
    }
}

/// Kích thước cửa sổ chat mong muốn sau khi đăng nhập (từ trạng thái đã lưu hoặc mặc định 1180×780).
pub fn saved_chat_window_size() -> (f64, f64, bool) {
    let dir = window_state::shell_data_dir();
    let saved = window_state::load_window_state(&dir);
    if saved.is_chat_layout() {
        let (w, h) = saved.logical_size();
        (w.clamp(500.0, 2560.0), h.clamp(560.0, 1600.0), saved.maximized)
    } else {
        (1180.0, 780.0, false)
    }
}

#[derive(Clone, Debug, Default)]
pub struct IncomingMessage {
    pub thread_id: String,
    pub thread_name: String,
    pub sender: String,
    pub text: String,
    pub is_group: bool,
    pub mine: bool,
    pub muted: bool,
}

pub fn notify_incoming(msg: IncomingMessage) {
    notification::notify_incoming(msg);
}

#[allow(dead_code)]
pub fn window_focused() -> bool {
    tray::window_focused()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hidden_start_requires_opt_in_session_and_tray() {
        for flags in 0..8 {
            assert_eq!(
                should_start_hidden(flags & 1 != 0, flags & 2 != 0, flags & 4 != 0),
                flags == 7
            );
        }
    }

    #[test]
    fn startup_grace_only_when_boot_noted() {
        assert!(!in_startup_grace(0, 100));
        assert!(!in_startup_grace(0, i64::MAX / 2));
        assert!(in_startup_grace(1_000, 1_000 + STARTUP_GRACE_MS - 1));
        assert!(!in_startup_grace(1_000, 1_000 + STARTUP_GRACE_MS));
    }

    #[test]
    fn startup_grace_survives_clock_noise() {
        assert!(!in_startup_grace(2_000, 1_000));
    }

    #[test]
    fn process_boot_clock_initializes_and_ticks() {
        mark_process_start();
        let a = boot_elapsed_ms();
        let b = boot_elapsed_ms();
        assert!(b >= a);
    }

    #[test]
    fn bundled_emoji_assets_extract_cleanly_to_fresh_dir() {
        let dir = std::env::temp_dir().join(format!(
            "dpchat-emoji-extract-test-{}-{}",
            std::process::id(),
            unix_ms()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        ensure_bundled_emoji_assets_in(&dir);
        let map = std::fs::read(dir.join("emoji-map.json")).expect("emoji-map.json");
        let sprite = std::fs::read(dir.join("emoji-sprite.png")).expect("emoji-sprite.png");
        assert!(map.len() > 10_000);
        assert!(sprite.starts_with(&[0x89, b'P', b'N', b'G']));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
