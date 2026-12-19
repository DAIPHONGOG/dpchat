//! Lớp ứng dụng (`src/app/`) — quản lý trạng thái GPUI, Tokio runtime,
//! điều phối sự kiện realtime và toàn bộ luồng nghiệp vụ bất đồng bộ.

pub mod app_lock;
pub mod bank_qr;
pub mod call_actions;
pub mod chat_actions;
pub mod events;
pub mod folder_zip;
pub mod line_actions;
pub mod media_actions;
pub mod media_cache;
pub mod nuc_vault;
pub mod quick_replies;
pub mod scheduler;
pub mod social_actions;
pub mod startup_sync;
pub mod store;
pub mod telegram_actions;
pub mod translate;
pub mod types;
pub mod updater_actions;
pub mod video_player;

use std::future::Future;
use std::path::Path;
use std::sync::atomic::{AtomicI64, Ordering};
use std::sync::{Mutex, OnceLock};

pub use store::AppStore;
pub use types::*;

static TOKIO_RT: OnceLock<tokio::runtime::Runtime> = OnceLock::new();
static DISPLAY_INFO: OnceLock<Mutex<DisplayInfo>> = OnceLock::new();
static LAST_MALLOC_TRIM_SECS: AtomicI64 = AtomicI64::new(0);

/// Tokio multi-thread runtime dùng chung cho mọi lệnh `api::*` / HTTP / SQLite / Call.
pub fn tokio_rt() -> &'static tokio::runtime::Runtime {
    TOKIO_RT.get_or_init(|| {
        tokio::runtime::Builder::new_multi_thread()
            .worker_threads(4)
            .max_blocking_threads(6)
            .thread_keep_alive(std::time::Duration::from_secs(8))
            .enable_all()
            .build()
            .expect("khoi tao tokio runtime that bai")
    })
}

/// Chạy future trên Tokio pool (không bao giờ chặn luồng UI GPUI).
pub fn spawn_bg<F>(fut: F) -> tokio::task::JoinHandle<F::Output>
where
    F: Future + Send + 'static,
    F::Output: Send + 'static,
{
    tokio_rt().spawn(fut)
}

pub fn display_info() -> DisplayInfo {
    DISPLAY_INFO
        .get_or_init(|| Mutex::new(DisplayInfo::default()))
        .lock()
        .map(|g| g.clone())
        .unwrap_or_default()
}

pub fn set_display_info(info: DisplayInfo) {
    if let Ok(mut g) = DISPLAY_INFO
        .get_or_init(|| Mutex::new(DisplayInfo::default()))
        .lock()
    {
        *g = info;
    }
}

/// Trả các trang C-heap đã `free()` (libsqlite3/Mesa/Vulkan) về OS, tối đa 1 lần / `min_interval_secs`.
pub fn trim_c_heap_throttled(min_interval_secs: u64) {
    #[cfg(all(target_os = "linux", target_env = "gnu"))]
    {
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs() as i64)
            .unwrap_or(0);
        let prev = LAST_MALLOC_TRIM_SECS.load(Ordering::Relaxed);
        if now.saturating_sub(prev) < min_interval_secs as i64 {
            return;
        }
        if LAST_MALLOC_TRIM_SECS
            .compare_exchange(prev, now, Ordering::SeqCst, Ordering::Relaxed)
            .is_ok()
        {
            // SAFETY: `malloc_trim(0)` là hàm glibc an toàn đa luồng chỉ trả bộ nhớ rảnh về hệ điều hành.
            unsafe {
                extern "C" {
                    fn malloc_trim(pad: usize) -> std::ffi::c_int;
                }
                let _ = malloc_trim(0);
            }
        }
    }
    #[cfg(not(all(target_os = "linux", target_env = "gnu")))]
    let _ = min_interval_secs;
}

pub fn clear_all_app_caches() {
    crate::api::clear_all_caches();
    media_cache::clear_cache();
    trim_c_heap_throttled(1);
}

/// Dọn RAM đa tầng an toàn (cache ảnh GPU + trạng thái nền tảng không hoạt động + 3 DB SQLite + allocator):
/// - `aggressive == false`: chế độ nhàn rỗi nhẹ (giữ ảnh phòng đang xem 0ms không chớp).
/// - `aggressive == true`: chế độ dọn sâu (ẩn khay hệ thống hoặc người dùng bấm "Giải phóng RAM ngay"),
///   kèm nhắc Windows thu gọn Working Set tiến trình.
pub fn reclaim_memory_now(
    store: gpui::Entity<AppStore>,
    aggressive: bool,
    notify_toast: bool,
    cx: &mut gpui::App,
) {
    let keep_tid = store.update(cx, |s, cx| {
        s.trim_inactive_platform_state();
        if aggressive {
            media_cache::trim_for_tray();
        } else {
            media_cache::trim_for_idle();
        }
        let active = s.active.clone();
        if notify_toast {
            cx.notify();
        }
        active
    });
    let dropped = media_cache::flush_dropped_images(cx);
    let store_done = store.clone();
    cx.spawn(async move |cx: &mut gpui::AsyncApp| {
        let _ = spawn_bg(async move {
            let _ = tokio::task::spawn_blocking(move || {
                crate::api::trim_aux_caches(keep_tid.as_deref());
                crate::api::shrink_db_memory();
                line_actions::line_core().shrink_memory();
                telegram_actions::tg_core().shrink_memory();
                media_cache::purge_allocator_memory();
                if aggressive {
                    media_cache::trim_windows_working_set();
                }
            })
            .await;
        })
        .await;
        tracing::info!(
            "[ram] thu gọn RAM đa tầng hoàn tất (aggressive={aggressive}, drop_image={dropped})"
        );
        if notify_toast {
            let mem_txt = media_cache::current_process_memory_mb()
                .map(|(ws, priv_mb)| format!("Working Set {ws:.0} MB · Private {priv_mb:.0} MB"))
                .unwrap_or_else(|| "Đã thu gọn bộ nhớ".to_string());
            let _ = cx.update(|cx| {
                store_done.update(cx, |s, cx| {
                    s.show_toast(format!("Đã giải phóng RAM ({mem_txt})"), false, cx);
                    cx.notify();
                });
            });
        }
    })
    .detach();
}

pub fn copy_to_clipboard(text: &str) -> bool {
    // Linux: ưu tiên process độc lập (`wl-copy`/`xclip`/`xsel`) giữ ownership
    // clipboard vĩnh viễn — arboard drop instance cuối sẽ phá X11 selection server
    // và chỉ nhờ clipboard manager (GNOME mặc định không có) giữ nội dung, khiến
    // dán ra ngoài thất bại dù app còn sống. Pattern khớp `copy_image_to_clipboard`.
    #[cfg(target_os = "linux")]
    {
        if copy_text_via_clip_tool(text) {
            return true;
        }
    }
    if let Ok(mut cb) = arboard::Clipboard::new() {
        if cb.set_text(text.to_string()).is_ok() {
            return true;
        }
    }
    false
}

/// Spawn `wl-copy`/`xclip`/`xsel` (Linux) — process độc lập giữ clipboard ngay cả
/// sau khi DPChat thoát hoặc arboard bị drop. Trả `true` khi tool đã thực sự nhận
/// selection (không chỉ `spawn` thành công).
#[cfg(target_os = "linux")]
fn copy_text_via_clip_tool(text: &str) -> bool {
    use std::io::Write;
    use std::process::{Command, Stdio};
    use std::time::Duration;

    let env_set = |key: &str| {
        std::env::var_os(key)
            .map(|v| !v.is_empty())
            .unwrap_or(false)
    };
    let wayland = env_set("WAYLAND_DISPLAY");
    let x11 = env_set("DISPLAY");
    // (binary, args, usable): chỉ chạy tool có backend màn hình tương ứng. xclip/xsel
    // thoát ngay vì "can't open display" khi DISPLAY rỗng nhưng `spawn` vẫn thành công,
    // nên lọc trước để không báo copy sai và bỏ qua arboard (#0113).
    let tools: &[(&str, &[&str], bool)] = if wayland {
        &[
            ("wl-copy", &[], true),
            ("xclip", &["-selection", "clipboard"], x11),
            ("xsel", &["--clipboard", "--input"], x11),
        ]
    } else {
        &[
            ("xclip", &["-selection", "clipboard"], x11),
            ("xsel", &["--clipboard", "--input"], x11),
            ("wl-copy", &[], wayland),
        ]
    };
    for &(bin, args, usable) in tools {
        if !usable {
            continue;
        }
        let Ok(mut child) = Command::new(bin)
            .args(args)
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
        else {
            continue;
        };

        // Thăm dò ngắn (~9ms): tool không kết nối được display/compositor sẽ thoát
        // ngay với mã lỗi; tool còn sống nghĩa là đã giữ selection (wl-copy fork
        // rồi parent thoát 0 → vẫn tính thành công, không chờ child).
        let mut early_exit: Option<std::process::ExitStatus> = None;
        for attempt in 0..3u8 {
            match child.try_wait() {
                Ok(Some(status)) => {
                    early_exit = Some(status);
                    break;
                }
                Ok(None) if attempt < 2 => std::thread::sleep(Duration::from_millis(3)),
                Ok(None) => break,
                Err(_) => break,
            }
        }
        if let Some(status) = early_exit {
            if status.success() {
                return true;
            }
            continue;
        }

        // write + wait trên thread riêng: tool không fork (biến thể/treo) sẽ block
        // thread clipboard, KHÔNG đóng băng UI thread (pattern copy_image_to_clipboard).
        // Giữ `child` trong slot chia sẻ để dọn được nếu spawn thread thất bại.
        let owned = text.to_string();
        let slot = std::sync::Arc::new(std::sync::Mutex::new(Some(child)));
        let slot_bg = std::sync::Arc::clone(&slot);
        let spawned = std::thread::Builder::new()
            .name(format!("dpchat-clip-{bin}"))
            .spawn(move || {
                let mut child = slot_bg.lock().ok().and_then(|mut g| g.take());
                if let Some(child) = child.as_mut() {
                    if let Some(mut stdin) = child.stdin.take() {
                        let _ = stdin.write_all(owned.as_bytes());
                    }
                    let _ = child.wait();
                }
            });
        if spawned.is_ok() {
            return true;
        }
        // Không spawn được thread canh stdin → dọn child (tránh zombie) rồi thử tool kế.
        if let Some(mut c) = slot.lock().ok().and_then(|mut g| g.take()) {
            let _ = c.kill();
            let _ = c.wait();
        }
    }
    false
}

/// Ghi hình ảnh (`image/png` + RGBA) vào clipboard hệ thống để dán sang ứng dụng khác.
/// Trên Linux ưu tiên `wl-copy --type image/png` (Wayland) / `xclip -t image/png` (X11) vì giữ
/// quyền sở hữu clipboard ngay cả sau khi trả về; fallback `arboard` giữ kết nối sống trong process.
pub fn copy_image_to_clipboard(
    png_bytes: &[u8],
    width: usize,
    height: usize,
    rgba: Vec<u8>,
) -> bool {
    #[cfg(target_os = "linux")]
    {
        use std::io::Write;
        use std::process::{Command, Stdio};
        let on_wayland = std::env::var_os("WAYLAND_DISPLAY").is_some();
        let candidates: &[(&str, &[&str])] = if on_wayland {
            &[
                ("wl-copy", &["--type", "image/png"]),
                ("xclip", &["-selection", "clipboard", "-t", "image/png", "-i"]),
            ]
        } else {
            &[
                ("xclip", &["-selection", "clipboard", "-t", "image/png", "-i"]),
                ("wl-copy", &["--type", "image/png"]),
            ]
        };
        for &(bin, args) in candidates {
            if let Ok(mut child) = Command::new(bin)
                .args(args)
                .stdin(Stdio::piped())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn()
            {
                let data = png_bytes.to_vec();
                std::thread::spawn(move || {
                    if let Some(mut stdin) = child.stdin.take() {
                        let _ = stdin.write_all(&data);
                    }
                    let _ = child.wait();
                });
                return true;
            }
        }
    }

    static PERSISTENT_CB: std::sync::OnceLock<std::sync::Mutex<Option<arboard::Clipboard>>> =
        std::sync::OnceLock::new();
    let slot = PERSISTENT_CB.get_or_init(|| std::sync::Mutex::new(None));
    if let Ok(mut g) = slot.lock() {
        if g.is_none() {
            *g = arboard::Clipboard::new().ok();
        }
        if let Some(cb) = g.as_mut() {
            let img_data = arboard::ImageData {
                width,
                height,
                bytes: std::borrow::Cow::Owned(rgba),
            };
            if cb.set_image(img_data).is_ok() {
                return true;
            }
        }
    }
    false
}

/// Ảnh dán từ clipboard cũ hơn ngưỡng này bị dọn khi dán ảnh mới.
const PASTE_FILE_TTL: std::time::Duration = std::time::Duration::from_secs(24 * 3600);

/// Thư mục chứa ảnh dán tạm: `<data_dir>/paste` (nằm trong thư mục dữ liệu 0700
/// của app) thay vì temp dir dùng chung — trên Linux `/tmp` cho mọi user đọc được.
fn paste_dir() -> Option<std::path::PathBuf> {
    let dir = crate::api::paste_dir();
    std::fs::create_dir_all(&dir).ok()?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700));
    }
    Some(dir)
}

/// Ghi ảnh dán ra file mới (tạo độc quyền, quyền 0600 trên Unix) và dọn ảnh dán cũ.
fn write_paste_file(png: &[u8]) -> Option<std::path::PathBuf> {
    use std::io::Write as _;
    let dir = paste_dir()?;
    if let Ok(entries) = std::fs::read_dir(&dir) {
        for e in entries.flatten() {
            let stale = e
                .metadata()
                .and_then(|m| m.modified())
                .ok()
                .and_then(|t| t.elapsed().ok())
                .is_some_and(|age| age > PASTE_FILE_TTL);
            if stale {
                let _ = std::fs::remove_file(e.path());
            }
        }
    }
    let ts = crate::system::unix_ms();
    for n in 0..16u32 {
        let name = if n == 0 {
            format!("dpchat-paste-{ts}.png")
        } else {
            format!("dpchat-paste-{ts}-{n}.png")
        };
        let path = dir.join(name);
        let mut opts = std::fs::OpenOptions::new();
        opts.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            opts.mode(0o600);
        }
        match opts.open(&path) {
            Ok(mut f) => {
                if f.write_all(png).is_ok() {
                    return Some(path);
                }
                let _ = std::fs::remove_file(&path);
                return None;
            }
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(_) => return None,
        }
    }
    None
}

/// Kiểm tra đường dẫn có phải định dạng ảnh phổ biến hay không.
pub fn is_image_file_path(path: &str) -> bool {
    let ext = std::path::Path::new(path)
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    matches!(
        ext.as_str(),
        "jpg" | "jpeg" | "png" | "webp" | "bmp" | "gif" | "jfif" | "heic"
    )
}

/// Kiểm tra đường dẫn có phải định dạng video phổ biến hay không.
pub fn is_video_file_path(path: &str) -> bool {
    let ext = std::path::Path::new(path)
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    matches!(
        ext.as_str(),
        "mp4" | "mov" | "mkv" | "webm" | "avi" | "m4v" | "3gp" | "wmv" | "flv"
    )
}

/// Đọc danh sách tệp (`CF_HDROP`) trên Clipboard Windows (khi người dùng bấm `Ctrl+C`
/// ảnh, video hoặc tệp trong Windows Explorer).
#[cfg(target_os = "windows")]
fn read_clipboard_hdrop_files() -> Vec<String> {
    use std::ptr::null_mut;
    use windows_sys::Win32::System::DataExchange::{
        CloseClipboard, GetClipboardData, IsClipboardFormatAvailable, OpenClipboard,
    };
    use windows_sys::Win32::UI::Shell::{DragQueryFileW, HDROP};

    const CF_HDROP: u32 = 15;

    struct ClipboardGuard;
    impl Drop for ClipboardGuard {
        fn drop(&mut self) {
            // SAFETY: `ClipboardGuard` chỉ được khởi tạo sau khi `OpenClipboard` trả về khác 0,
            // do đó `CloseClipboard` luôn đóng đúng phiên clipboard đang mở của luồng hiện tại.
            unsafe {
                let _ = CloseClipboard();
            }
        }
    }

    // SAFETY: Các API Win32 clipboard (`IsClipboardFormatAvailable`, `OpenClipboard`,
    // `GetClipboardData`, `DragQueryFileW`) được gọi tuần tự trên cùng một luồng; `ClipboardGuard`
    // đảm bảo `CloseClipboard` luôn thực thi trước khi thoát và bộ đệm UTF-16 cấp phát đủ `len + 1`.
    unsafe {
        if IsClipboardFormatAvailable(CF_HDROP) == 0 {
            return Vec::new();
        }
        if OpenClipboard(null_mut()) == 0 {
            return Vec::new();
        }
        let _guard = ClipboardGuard;
        let handle = GetClipboardData(CF_HDROP);
        if handle.is_null() {
            return Vec::new();
        }
        let hdrop = handle as HDROP;
        let count = DragQueryFileW(hdrop, u32::MAX, null_mut(), 0);
        if count == 0 || count > 200 {
            return Vec::new();
        }
        let mut out = Vec::with_capacity(count as usize);
        for idx in 0..count {
            let len = DragQueryFileW(hdrop, idx, null_mut(), 0);
            if len == 0 {
                continue;
            }
            let mut buf = vec![0u16; (len as usize) + 1];
            let written = DragQueryFileW(hdrop, idx, buf.as_mut_ptr(), buf.len() as u32);
            if written > 0 {
                let s = String::from_utf16_lossy(&buf[..written as usize]);
                if !s.is_empty() && std::path::Path::new(&s).is_file() {
                    out.push(s);
                }
            }
        }
        out
    }
}

/// Đọc ảnh hoặc danh sách tệp/video từ clipboard (hỗ trợ Windows `CF_HDROP`, `arboard`, Wayland `wl-paste`).
pub fn read_clipboard_media() -> Option<Vec<String>> {
    // 1. Trên Windows: ưu tiên đọc danh sách tệp `CF_HDROP` trước để giữ nguyên tên & định dạng gốc
    //    cho cả ảnh, video lẫn tài liệu copy từ Windows Explorer.
    #[cfg(target_os = "windows")]
    {
        let hdrop_files = read_clipboard_hdrop_files();
        if !hdrop_files.is_empty() {
            return Some(hdrop_files);
        }
    }
    // 2. Thử đọc ảnh bitmap qua arboard (ảnh chụp màn hình, copy ảnh từ trình duyệt...).
    if let Ok(mut cb) = arboard::Clipboard::new() {
        if let Ok(img) = cb.get_image() {
            if let Some(rgba) =
                image::RgbaImage::from_raw(img.width as u32, img.height as u32, img.bytes.into_owned())
            {
                let mut png = std::io::Cursor::new(Vec::new());
                if rgba.write_to(&mut png, image::ImageFormat::Png).is_ok() {
                    if let Some(path) = write_paste_file(png.get_ref()) {
                        return Some(vec![path.to_string_lossy().into_owned()]);
                    }
                }
            }
        }
    }
    // 3. Linux Wayland/X11: kiểm tra `text/uri-list` hoặc `image/png` từ `wl-paste` / `xclip`.
    #[cfg(target_os = "linux")]
    {
        use std::process::Command;
        let on_wayland = std::env::var_os("WAYLAND_DISPLAY").is_some();
        if on_wayland {
            if let Ok(out) = Command::new("wl-paste").args(["--list-types"]).output() {
                if out.status.success() {
                    let types = String::from_utf8_lossy(&out.stdout);
                    if types.lines().any(|l| l.trim() == "text/uri-list") {
                        if let Ok(uri_out) =
                            Command::new("wl-paste").args(["--type", "text/uri-list"]).output()
                        {
                            let paths = parse_uri_list(&String::from_utf8_lossy(&uri_out.stdout));
                            if !paths.is_empty() {
                                return Some(paths);
                            }
                        }
                    }
                    if types.lines().any(|l| l.trim() == "image/png") {
                        if let Ok(img_out) =
                            Command::new("wl-paste").args(["--type", "image/png"]).output()
                        {
                            if !img_out.stdout.is_empty() {
                                if let Some(path) = write_paste_file(&img_out.stdout) {
                                    return Some(vec![path.to_string_lossy().into_owned()]);
                                }
                            }
                        }
                    }
                }
            }
        }
    }
    None
}

/// Đọc dữ liệu HTML có định dạng (`text/html`) từ clipboard hệ thống để hỗ trợ dán văn bản
/// giàu định dạng (từ trình duyệt, trình soạn thảo văn bản, tài liệu trực tuyến…) vào chế độ Rich Text (`Aa`).
pub fn read_clipboard_html() -> Option<String> {
    #[cfg(target_os = "linux")]
    {
        use std::process::Command;
        let on_wayland = std::env::var_os("WAYLAND_DISPLAY").is_some();
        if on_wayland {
            if let Ok(out) = Command::new("wl-paste").args(["--list-types"]).output() {
                if out.status.success() {
                    let types = String::from_utf8_lossy(&out.stdout);
                    let html_mime = types
                        .lines()
                        .map(str::trim)
                        .find(|t| *t == "text/html" || t.starts_with("text/html;"));
                    if let Some(mime) = html_mime {
                        if let Ok(html_out) = Command::new("wl-paste")
                            .args(["--no-newline", "--type", mime])
                            .output()
                        {
                            if html_out.status.success() && !html_out.stdout.is_empty() {
                                let s = String::from_utf8_lossy(&html_out.stdout).into_owned();
                                if !s.trim().is_empty() {
                                    return Some(s);
                                }
                            }
                        }
                    }
                }
            }
        }
        // Fallback X11 / XWayland qua `xclip`.
        if let Ok(out) = Command::new("xclip")
            .args(["-selection", "clipboard", "-o", "-t", "text/html"])
            .output()
        {
            if out.status.success() && !out.stdout.is_empty() {
                let s = String::from_utf8_lossy(&out.stdout).into_owned();
                if !s.trim().is_empty() {
                    return Some(s);
                }
            }
        }
    }
    None
}

fn parse_uri_list(raw: &str) -> Vec<String> {
    let mut out = Vec::new();
    for line in raw.lines() {
        let s = line.trim();
        if s.is_empty() || s.starts_with('#') {
            continue;
        }
        if let Some(rest) = s.strip_prefix("file://") {
            let decoded = percent_decode_path(rest);
            if Path::new(&decoded).exists() {
                out.push(decoded);
            }
        }
    }
    out
}

pub fn percent_decode_path(raw: &str) -> String {
    let bytes = raw.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            if let Ok(s) = std::str::from_utf8(&bytes[i + 1..i + 3]) {
                if let Ok(v) = u8::from_str_radix(s, 16) {
                    out.push(v);
                    i += 3;
                    continue;
                }
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

pub fn is_image_path(path: &str) -> bool {
    let low = path.to_ascii_lowercase();
    [".png", ".jpg", ".jpeg", ".webp", ".gif", ".bmp", ".heic", ".avif"]
        .iter()
        .any(|ext| low.ends_with(ext))
}

pub async fn pick_files_native(title: &str, images_only: bool, multiple: bool) -> Vec<String> {
    let mut dlg = rfd::AsyncFileDialog::new().set_title(title);
    if images_only {
        dlg = dlg.add_filter(
            "Images",
            &["png", "jpg", "jpeg", "webp", "gif", "bmp", "avif"],
        );
    }
    if multiple {
        dlg.pick_files()
            .await
            .unwrap_or_default()
            .into_iter()
            .map(|f| f.path().to_string_lossy().into_owned())
            .collect()
    } else {
        dlg.pick_file()
            .await
            .map(|f| vec![f.path().to_string_lossy().into_owned()])
            .unwrap_or_default()
    }
}

/// Mở hộp thoại chọn thư mục gốc của hệ điều hành (dùng cho chọn thư mục tải xuống mặc định).
pub async fn pick_folder_native(title: &str, initial_dir: Option<&Path>) -> Option<String> {
    let mut dlg = rfd::AsyncFileDialog::new().set_title(title);
    if let Some(dir) = initial_dir.filter(|d| d.is_dir()) {
        dlg = dlg.set_directory(dir);
    }
    dlg.pick_folder()
        .await
        .map(|h| h.path().to_string_lossy().into_owned())
}

/// Mở hộp thoại Lưu tệp (Save As) trỏ sẵn vào thư mục tải xuống mặc định với tên gợi ý
/// (đã tự gắn `(1)`, `(2)`… nếu trùng tên).
pub async fn save_file_dialog_native(
    title: &str,
    initial_dir: &Path,
    suggested_name: &str,
) -> Option<std::path::PathBuf> {
    let _ = std::fs::create_dir_all(initial_dir);
    let mut dlg = rfd::AsyncFileDialog::new()
        .set_title(title)
        .set_file_name(suggested_name);
    #[cfg(target_os = "windows")]
    if let Some(extension) = Path::new(suggested_name)
        .extension()
        .and_then(|extension| extension.to_str())
        .filter(|extension| !extension.is_empty() && extension.chars().all(char::is_alphanumeric))
    {
        dlg = dlg.add_filter(extension, &[extension]);
    }
    if initial_dir.is_dir() {
        dlg = dlg.set_directory(initial_dir);
    }
    dlg.save_file().await.map(|h| h.path().to_path_buf())
}

fn spawn_shell_open(target: String) {
    tokio_rt().spawn_blocking(move || {
        #[cfg(target_os = "windows")]
        {
            use std::ffi::OsStr;
            use std::os::windows::ffi::OsStrExt;
            use windows_sys::Win32::System::Com::{
                COINIT_APARTMENTTHREADED, COINIT_DISABLE_OLE1DDE, CoInitializeEx, CoUninitialize,
            };
            use windows_sys::Win32::UI::Shell::ShellExecuteW;
            use windows_sys::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;

            /// Guard RAII đảm bảo `CoUninitialize` chỉ chạy khi `CoInitializeEx` thành công trên luồng này.
            struct ComGuard(bool);
            impl Drop for ComGuard {
                fn drop(&mut self) {
                    if self.0 {
                        // SAFETY: `self.0` là `true` chỉ khi `CoInitializeEx` trả về `hr >= 0` trên chính luồng này.
                        unsafe {
                            CoUninitialize();
                        }
                    }
                }
            }

            // SAFETY: Khởi tạo COM STA trên luồng worker `spawn_blocking`; `ComGuard` đảm bảo giải phóng cân bằng khi thoát scope.
            let hr = unsafe {
                CoInitializeEx(
                    std::ptr::null_mut(),
                    (COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE) as u32,
                )
            };
            let _com = ComGuard(hr >= 0);

            let verb: Vec<u16> = OsStr::new("open")
                .encode_wide()
                .chain(std::iter::once(0))
                .collect();
            let wide: Vec<u16> = OsStr::new(&target)
                .encode_wide()
                .chain(std::iter::once(0))
                .collect();
            // SAFETY: `verb` và `wide` đều là chuỗi UTF-16 kết thúc bằng NUL hợp lệ trong suốt lời gọi `ShellExecuteW`.
            let res = unsafe {
                ShellExecuteW(
                    std::ptr::null_mut(),
                    verb.as_ptr(),
                    wide.as_ptr(),
                    std::ptr::null(),
                    std::ptr::null(),
                    SW_SHOWNORMAL,
                )
            };
            drop(_com);
            if (res as isize) <= 32 {
                let _ = open::that_detached(&target);
            }
        }
        #[cfg(not(target_os = "windows"))]
        {
            let _ = open::that_detached(&target);
        }
    });
}

pub fn open_external(url: &str) {
    let u = url.trim();
    let low = u.to_ascii_lowercase();
    if !low.starts_with("http://") && !low.starts_with("https://") {
        return;
    }
    spawn_shell_open(u.to_string());
}

pub fn open_local(path: &str) {
    let p = path.trim();
    if p.is_empty() {
        return;
    }
    spawn_shell_open(p.to_string());
}

/// Mở thư mục chứa tệp trên trình quản lý tệp hệ thống (ưu tiên highlight đúng tệp qua DBus FileManager1 trên Linux).
#[cfg(target_os = "linux")]
fn percent_encode_file_uri(abs: &Path) -> String {
    let mut out = String::from("file://");
    for &b in abs.as_os_str().as_encoded_bytes() {
        let safe = b.is_ascii_alphanumeric() || matches!(b, b'/' | b'-' | b'_' | b'.' | b'~');
        if safe {
            out.push(b as char);
        } else {
            use std::fmt::Write as _;
            let _ = write!(out, "%{b:02X}");
        }
    }
    out
}

pub fn reveal_in_folder(path: &str) {
    let p = path.trim().to_string();
    if p.is_empty() {
        return;
    }
    // Chạy nền qua `spawn_blocking` để không bao giờ chặn luồng UI chính (ổ mạng/FUSE/dbus-send).
    drop(tokio_rt().spawn_blocking(move || {
        let pb = Path::new(&p);
        #[cfg(target_os = "linux")]
        {
            if pb.exists() {
                let abs = std::fs::canonicalize(pb).unwrap_or_else(|_| pb.to_path_buf());
                let uri = percent_encode_file_uri(&abs);
                let dbus_ok = std::process::Command::new("dbus-send")
                    .args([
                        "--session",
                        "--dest=org.freedesktop.FileManager1",
                        "--type=method_call",
                        "/org/freedesktop/FileManager1",
                        "org.freedesktop.FileManager1.ShowItems",
                        &format!("array:string:{uri}"),
                        "string:",
                    ])
                    .stdout(std::process::Stdio::null())
                    .stderr(std::process::Stdio::null())
                    .spawn()
                    .is_ok();
                if dbus_ok {
                    return;
                }
            }
        }
        #[cfg(target_os = "windows")]
        {
            if pb.is_file() {
                use std::os::windows::process::CommandExt as _;
                let mut cmd = std::process::Command::new("explorer");
                cmd.creation_flags(0x0800_0000).arg("/select,").arg(pb);
                if cmd.spawn().is_ok() {
                    return;
                }
            }
        }
        #[cfg(target_os = "macos")]
        {
            if pb.is_file()
                && std::process::Command::new("open")
                    .arg("-R")
                    .arg(pb)
                    .spawn()
                    .is_ok()
            {
                return;
            }
        }
        let target = if pb.is_dir() {
            pb.to_path_buf()
        } else {
            pb.parent()
                .filter(|d| !d.as_os_str().is_empty())
                .map(Path::to_path_buf)
                .unwrap_or_else(|| pb.to_path_buf())
        };
        let _ = open::that_detached(target);
    }));
}

pub fn is_openable_local(path: &str) -> bool {
    !path.trim().is_empty() && Path::new(path.trim()).exists()
}

/// Phát hoặc dừng tệp tin nhắn thoại cục bộ (`.m4a`, `.ogg`, `.mp3`, `.wav`…) ngay trong DPChat
/// bằng trình phát nội bộ `system::sound::play_preview_checked` (tự giải mã qua `bin/ffmpeg.exe`).
/// Dùng chung đồng nhất cho cả LINE, Telegram và Zalo để đảm bảo luôn chỉ phát 1 tin tại 1 thời điểm.
pub fn play_or_toggle_local_voice(
    store: gpui::Entity<AppStore>,
    voice_key: String,
    local_path: std::path::PathBuf,
    cx: &mut gpui::App,
) {
    let already_playing = store.read(cx).playing_voice_url.as_deref() == Some(voice_key.as_str());
    if already_playing {
        crate::system::sound::stop_preview();
        store.update(cx, |s, cx| {
            s.playing_voice_url = None;
            s.playing_voice_started_at = None;
            cx.notify();
        });
        return;
    }

    crate::system::sound::stop_preview();
    let req_id = store.update(cx, |s, cx| {
        s.playing_voice_request = s.playing_voice_request.wrapping_add(1);
        s.playing_voice_url = Some(voice_key.clone());
        s.playing_voice_started_at = None;
        cx.notify();
        s.playing_voice_request
    });
    let st_bg = store.clone();
    cx.spawn(async move |cx: &mut gpui::AsyncApp| {
        let play_res = spawn_bg(async move {
            tokio::task::spawn_blocking(move || {
                crate::system::sound::play_preview_checked(&local_path)
            })
            .await
            .unwrap_or_else(|e| Err(e.to_string()))
        })
        .await
        .unwrap_or_else(|e| Err(e.to_string()));

        let playback_gen = match play_res {
            Ok(gen) => gen,
            Err(err) => {
                let _ = cx.update(|cx| {
                    st_bg.update(cx, |s, cx| {
                        if s.playing_voice_request == req_id
                            && s.playing_voice_url.as_deref() == Some(voice_key.as_str())
                        {
                            s.playing_voice_url = None;
                            s.playing_voice_started_at = None;
                            s.show_toast(err, true, cx);
                            cx.notify();
                        }
                    });
                });
                return;
            }
        };

        let started = std::time::Instant::now();
        let _ = cx.update(|cx| {
            st_bg.update(cx, |s, cx| {
                if s.playing_voice_request == req_id
                    && s.playing_voice_url.as_deref() == Some(voice_key.as_str())
                {
                    s.playing_voice_started_at = Some(started);
                    cx.notify();
                }
            });
        });

        loop {
            cx.background_executor()
                .timer(std::time::Duration::from_millis(90))
                .await;
            let still_active = st_bg.read_with(cx, |s, _| {
                s.playing_voice_request == req_id
                    && s.playing_voice_url.as_deref() == Some(voice_key.as_str())
            });
            if !still_active {
                if crate::system::sound::preview_generation() == playback_gen {
                    crate::system::sound::stop_preview();
                }
                break;
            }
            let running = crate::system::sound::preview_generation() == playback_gen
                && crate::system::sound::preview_is_playing();
            if !running {
                let _ = cx.update(|cx| {
                    st_bg.update(cx, |s, cx| {
                        if s.playing_voice_request == req_id
                            && s.playing_voice_url.as_deref() == Some(voice_key.as_str())
                        {
                            s.playing_voice_url = None;
                            s.playing_voice_started_at = None;
                            cx.notify();
                        }
                    });
                });
                break;
            }
            let _ = cx.update(|cx| {
                st_bg.update(cx, |_, cx| cx.notify());
            });
        }
    })
    .detach();
}

/// Bắt đầu phiên ghi âm micro cho nền tảng `target` và bật ticker 120ms cập nhật sóng âm UI.
pub fn start_voice_recording_with_ticker(
    store: gpui::Entity<AppStore>,
    target: crate::system::voice_recorder::VoiceTarget,
    cx: &mut gpui::App,
) -> bool {
    crate::system::sound::stop_preview();
    if let Err(err) = crate::system::voice_recorder::start_recording(target) {
        store.update(cx, |s, cx| {
            s.voice_rec_target = None;
            s.show_toast(err, true, cx);
            cx.notify();
        });
        return false;
    }
    store.update(cx, |s, cx| {
        s.playing_voice_url = None;
        s.playing_voice_started_at = None;
        s.voice_rec_target = Some(target);
        s.voice_rec_sending = false;
        cx.notify();
    });
    let st_tick = store.clone();
    cx.spawn(async move |cx: &mut gpui::AsyncApp| {
        loop {
            cx.background_executor()
                .timer(std::time::Duration::from_millis(120))
                .await;
            let snap = crate::system::voice_recorder::snapshot();
            if !snap.active || snap.target != Some(target) {
                break;
            }
            let _ = cx.update(|cx| {
                st_tick.update(cx, |s, cx| {
                    if s.voice_rec_target == Some(target) {
                        cx.notify();
                    }
                });
            });
        }
    })
    .detach();
    true
}

/// Huỷ phiên ghi âm đang mở trên bất kỳ nền tảng nào.
pub fn cancel_voice_recording(store: gpui::Entity<AppStore>, cx: &mut gpui::App) {
    crate::system::voice_recorder::cancel_recording();
    store.update(cx, |s, cx| {
        s.voice_rec_target = None;
        s.voice_rec_sending = false;
        cx.notify();
    });
}

#[cfg(test)]
mod media_kind_tests {
    use super::{is_image_file_path, is_video_file_path};

    #[test]
    fn classifies_common_images_videos_and_documents() {
        assert!(is_image_file_path("C:\\Downloads\\photo.JPG"));
        assert!(is_image_file_path("/tmp/shot.png"));
        assert!(is_image_file_path("sticker.webp"));
        assert!(!is_image_file_path("clip.mp4"));
        assert!(!is_image_file_path("report.pdf"));

        assert!(is_video_file_path("C:\\Videos\\clip.MP4"));
        assert!(is_video_file_path("movie.mov"));
        assert!(is_video_file_path("rec.mkv"));
        assert!(!is_video_file_path("photo.jpg"));
        assert!(!is_video_file_path("archive.zip"));
    }
}
