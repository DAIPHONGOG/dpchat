//! Cơ chế chống mở trùng ứng dụng (single-instance guard) thuần Rust đa nền tảng:
//! - **Linux / macOS:** Unix domain socket cục bộ (`<runtime_or_data_dir>/dpchat.sock`).
//!   Instance thứ 2 gửi lệnh `SHOW` rồi thoát êm; instance chính nhận lệnh và nổi cửa sổ chính lên trước.
//! - **Windows:** Win32 Named Mutex (`Local\DPChatSingleInstanceMutex`) + auto-reset Named Event
//!   (`Local\DPChatShowMainEvent`). Instance thứ 2 báo hiệu Event rồi thoát êm; luồng nền nhẹ ở
//!   instance chính gọi `tray::request_show_main()`.
//!
//! Có thể tắt khi test/debug nhiều bản song song bằng `DPCHAT_ALLOW_MULTI_INSTANCE=1`.

use std::sync::{Mutex, OnceLock};
#[cfg(target_os = "windows")]
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};

use tracing::{debug, info};

static ACTIVE_GUARD: OnceLock<Mutex<Option<InstanceGuard>>> = OnceLock::new();

fn active_guard_slot() -> &'static Mutex<Option<InstanceGuard>> {
    ACTIVE_GUARD.get_or_init(|| Mutex::new(None))
}

/// Lưu `InstanceGuard` vào slot toàn cục để `updater` có thể giải phóng chủ động trước khi relaunch.
pub struct InstanceGuardScope;

impl Drop for InstanceGuardScope {
    fn drop(&mut self) {
        release_guard();
    }
}

pub fn install_guard(guard: InstanceGuard) -> InstanceGuardScope {
    if let Ok(mut slot) = active_guard_slot().lock() {
        *slot = Some(guard);
    }
    InstanceGuardScope
}

/// Giải phóng ngay khoá single-instance (dùng trước khi tự cập nhật mở tiến trình mới).
pub fn release_guard() {
    let guard = active_guard_slot().lock().ok().and_then(|mut s| s.take());
    drop(guard);
}

/// Giữ tài nguyên khoá single-instance sống xuyên suốt vòng đời tiến trình chính.
pub struct InstanceGuard {
    #[cfg(unix)]
    socket_path: Option<std::path::PathBuf>,
    #[cfg(target_os = "windows")]
    _mutex_handle: usize,
    #[cfg(target_os = "windows")]
    _event_handle: usize,
    #[cfg(target_os = "windows")]
    stop: Option<Arc<AtomicBool>>,
    #[cfg(target_os = "windows")]
    worker: Option<std::thread::JoinHandle<()>>,
}

#[cfg(unix)]
impl Drop for InstanceGuard {
    fn drop(&mut self) {
        if let Some(p) = self.socket_path.take() {
            let _ = std::fs::remove_file(p);
        }
    }
}

#[cfg(target_os = "windows")]
impl Drop for InstanceGuard {
    fn drop(&mut self) {
        use windows_sys::Win32::Foundation::CloseHandle;
        use windows_sys::Win32::System::Threading::SetEvent;
        if let Some(stop) = self.stop.take() {
            stop.store(true, Ordering::Release);
        }
        if self._event_handle != 0 {
            // SAFETY: `_event_handle` là Win32 event handle hợp lệ còn mở cho tới sau khi `worker.join()` kết thúc bên dưới.
            unsafe {
                let _ = SetEvent(self._event_handle as _);
            }
        }
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
        // SAFETY: Luồng nền đã dừng hẳn sau `join()`; đóng mỗi handle đúng một lần khi khác 0.
        unsafe {
            if self._event_handle != 0 {
                let _ = CloseHandle(self._event_handle as _);
            }
            if self._mutex_handle != 0 {
                let _ = CloseHandle(self._mutex_handle as _);
            }
        }
    }
}

/// Thử chiếm quyền instance duy nhất:
/// - `Some(guard)`: đây là instance chính — giữ `guard` sống đến khi app thoát.
/// - `None`: đã có một instance DPChat khác đang chạy và đã được yêu cầu nổi cửa sổ lên;
///   caller nên thoát tiến trình hiện tại với mã 0.
pub fn acquire_or_activate() -> Option<InstanceGuard> {
    if std::env::var("DPCHAT_ALLOW_MULTI_INSTANCE").ok().as_deref() == Some("1")
        || crate::selftest::is_headless_self_test()
    {
        return Some(InstanceGuard {
            #[cfg(unix)]
            socket_path: None,
            #[cfg(target_os = "windows")]
            _mutex_handle: 0,
            #[cfg(target_os = "windows")]
            _event_handle: 0,
            #[cfg(target_os = "windows")]
            stop: None,
            #[cfg(target_os = "windows")]
            worker: None,
        });
    }

    #[cfg(unix)]
    {
        acquire_unix()
    }
    #[cfg(target_os = "windows")]
    {
        acquire_windows()
    }
    #[cfg(not(any(unix, target_os = "windows")))]
    {
        Some(InstanceGuard {})
    }
}

#[cfg(unix)]
fn unix_socket_path() -> std::path::PathBuf {
    if let Some(dir) = std::env::var_os("XDG_RUNTIME_DIR") {
        let p = std::path::PathBuf::from(dir);
        if p.is_dir() {
            return p.join("dpchat.sock");
        }
    }
    let dir = super::window_state::shell_data_dir();
    let _ = std::fs::create_dir_all(&dir);
    dir.join("dpchat.sock")
}

#[cfg(unix)]
fn acquire_unix() -> Option<InstanceGuard> {
    use std::io::{Read as _, Write as _};
    use std::os::unix::fs::PermissionsExt as _;
    use std::os::unix::net::{UnixListener, UnixStream};
    use std::time::Duration;

    let sock_path = unix_socket_path();

    // 1) Nếu đã có instance đang lắng nghe -> gửi lệnh SHOW và thoát gọn.
    if let Ok(mut stream) = UnixStream::connect(&sock_path) {
        let _ = stream.set_write_timeout(Some(Duration::from_millis(500)));
        let _ = stream.write_all(b"SHOW\n");
        let _ = stream.flush();
        info!("[single-instance] Đã gửi tín hiệu kích hoạt tới tiến trình DPChat đang chạy");
        return None;
    }

    // 2) Không kết nối được (socket cũ mồ côi sau crash) -> dọn và bind mới.
    if sock_path.exists() {
        let _ = std::fs::remove_file(&sock_path);
    }
    let listener = match UnixListener::bind(&sock_path) {
        Ok(l) => l,
        Err(e) => {
            debug!("[single-instance] Không bind được socket {:?}: {e} — bỏ qua guard", sock_path);
            return Some(InstanceGuard { socket_path: None });
        }
    };
    let _ = std::fs::set_permissions(&sock_path, std::fs::Permissions::from_mode(0o600));

    std::thread::Builder::new()
        .name("dpchat-single-instance".into())
        .spawn(move || {
            for incoming in listener.incoming() {
                let Ok(mut stream) = incoming else {
                    continue;
                };
                let _ = stream.set_read_timeout(Some(Duration::from_millis(400)));
                let mut buf = [0u8; 32];
                let n = stream.read(&mut buf).unwrap_or(0);
                let cmd = std::str::from_utf8(&buf[..n]).unwrap_or("").trim();
                if cmd.is_empty() || cmd.eq_ignore_ascii_case("SHOW") {
                    super::tray::request_show_main();
                }
            }
        })
        .ok();

    Some(InstanceGuard {
        socket_path: Some(sock_path),
    })
}

#[cfg(target_os = "windows")]
fn acquire_windows() -> Option<InstanceGuard> {
    use std::ptr;
    use windows_sys::Win32::Foundation::{
        CloseHandle, ERROR_ALREADY_EXISTS, GetLastError, WAIT_OBJECT_0,
    };
    use windows_sys::Win32::System::Threading::{
        CreateEventW, CreateMutexW, EVENT_MODIFY_STATE, INFINITE, OpenEventW, SetEvent,
        WaitForSingleObject,
    };

    fn to_wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }

    let mutex_name = to_wide("Local\\DPChatSingleInstanceMutex_v1");
    let event_name = to_wide("Local\\DPChatShowMainEvent_v1");

    // SAFETY: `mutex_name` là chuỗi UTF-16 kết thúc bằng NUL hợp lệ trong suốt lời gọi `CreateMutexW`.
    let mutex = unsafe { CreateMutexW(ptr::null(), 1, mutex_name.as_ptr()) };
    if mutex.is_null() {
        debug!("[single-instance] CreateMutexW thất bại — bỏ qua guard");
        return Some(InstanceGuard {
            _mutex_handle: 0,
            _event_handle: 0,
            stop: None,
            worker: None,
        });
    }

    // SAFETY: `GetLastError` đọc mã lỗi thread-local ngay sau `CreateMutexW`.
    let already_exists = unsafe { GetLastError() } == ERROR_ALREADY_EXISTS;
    if already_exists {
        // SAFETY: `event_name` là chuỗi UTF-16 kết thúc bằng NUL hợp lệ.
        let ev = unsafe { OpenEventW(EVENT_MODIFY_STATE, 0, event_name.as_ptr()) };
        if !ev.is_null() {
            // SAFETY: `ev` là event handle hợp lệ vừa mở bởi `OpenEventW`, đóng ngay sau khi báo hiệu.
            unsafe {
                let _ = SetEvent(ev);
                let _ = CloseHandle(ev);
            }
        }
        // SAFETY: `mutex` khác null vừa nhận từ `CreateMutexW`, giải phóng trước khi thoát instance phụ.
        unsafe {
            let _ = CloseHandle(mutex);
        }
        info!("[single-instance] Đã kích hoạt cửa sổ DPChat đang chạy sẵn");
        return None;
    }

    // SAFETY: `event_name` là chuỗi UTF-16 kết thúc bằng NUL hợp lệ.
    let event = unsafe { CreateEventW(ptr::null(), 0, 0, event_name.as_ptr()) };
    let mut stop_arc = None;
    let mut worker_handle = None;
    if !event.is_null() {
        let ev_raw = event as usize;
        let stop = Arc::new(AtomicBool::new(false));
        let stop_bg = stop.clone();
        if let Ok(handle) = std::thread::Builder::new()
            .name("dpchat-single-instance".into())
            .spawn(move || loop {
                // SAFETY: `ev_raw` là event handle hợp lệ sống đến khi `InstanceGuard::drop` gọi `SetEvent` và `worker.join()` trước khi `CloseHandle`.
                let r = unsafe { WaitForSingleObject(ev_raw as _, INFINITE) };
                if stop_bg.load(Ordering::Acquire) {
                    break;
                }
                if r == WAIT_OBJECT_0 {
                    super::tray::request_show_main();
                } else {
                    break;
                }
            })
        {
            stop_arc = Some(stop);
            worker_handle = Some(handle);
        }
    }

    Some(InstanceGuard {
        _mutex_handle: mutex as usize,
        _event_handle: event as usize,
        stop: stop_arc,
        worker: worker_handle,
    })
}
