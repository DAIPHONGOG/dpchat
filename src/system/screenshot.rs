//! Chụp ảnh màn hình native trên Windows (GDI + Win32 Overlay):
//! - Hỗ trợ chụp vùng chọn cục bộ (kéo chuột khoanh vùng trên toàn bộ không gian đa màn hình).
//! - Hỗ trợ chụp 1 màn hình cụ thể hoặc tất cả màn hình.
//! - Tuỳ chọn ẩn cửa sổ DPChat trước khi chụp rồi tự động hiện lại (kể cả khi bấm Esc huỷ).
//! - Xuất chuẩn `.jpg` (chất lượng 92%) và trả về bộ đệm RGBA để sao chép ngay vào Clipboard.

use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

/// Thông tin một màn hình vật lý (toạ độ VirtualScreen).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MonitorInfo {
    /// Số thứ tự hiển thị (1-based).
    pub index: usize,
    pub x: i32,
    pub y: i32,
    pub width: u32,
    pub height: u32,
    pub is_primary: bool,
}

/// Chế độ phạm vi chụp màn hình.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CaptureMode {
    /// Kéo chuột khoanh 1 vùng bất kỳ trên màn hình.
    Region,
    /// Chụp trọn vẹn 1 màn hình cụ thể theo hình chữ nhật VirtualScreen.
    Monitor {
        x: i32,
        y: i32,
        width: u32,
        height: u32,
    },
    /// Chụp gộp toàn bộ tất cả các màn hình (VirtualScreen).
    AllMonitors,
}

/// Kết quả ảnh chụp màn hình đã lưu đĩa và sẵn sàng copy Clipboard.
#[derive(Clone, Debug)]
pub struct CapturedScreenshot {
    pub path: String,
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
}

/// Trạng thái trả về sau khi chạy phiên chụp màn hình.
#[derive(Debug)]
pub enum CaptureOutcome {
    Captured(CapturedScreenshot),
    Cancelled,
}

/// Lấy `HWND` cửa sổ đang hoạt động của DPChat ngay trên luồng giao diện trước khi đẩy sang worker.
pub fn capture_active_window_hwnd() -> isize {
    #[cfg(target_os = "windows")]
    // SAFETY: `GetActiveWindow` và `GetForegroundWindow` là API Win32 chỉ đọc HWND hiện tại, không giải tham chiếu con trỏ ngoài.
    unsafe {
        use windows_sys::Win32::UI::Input::KeyboardAndMouse::GetActiveWindow;
        use windows_sys::Win32::UI::WindowsAndMessaging::GetForegroundWindow;

        let active = GetActiveWindow();
        if !active.is_null() {
            return active as isize;
        }
        GetForegroundWindow() as isize
    }
    #[cfg(not(target_os = "windows"))]
    {
        0
    }
}

/// Liệt kê các màn hình đang kết nối (màn hình chính xếp đầu tiên).
pub fn list_monitors() -> Vec<MonitorInfo> {
    #[cfg(target_os = "windows")]
    {
        win32_impl::list_monitors()
    }
    #[cfg(not(target_os = "windows"))]
    {
        Vec::new()
    }
}

/// Thực hiện chụp màn hình đồng bộ (nên chạy trên luồng nền `spawn_blocking`).
pub fn capture_screen(
    mode: CaptureMode,
    hide_app_window: bool,
    app_hwnd: isize,
) -> Result<CaptureOutcome, String> {
    #[cfg(target_os = "windows")]
    {
        win32_impl::capture_screen(mode, hide_app_window, app_hwnd)
    }
    #[cfg(not(target_os = "windows"))]
    {
        let _ = (mode, hide_app_window, app_hwnd);
        Err("Tính năng chụp ảnh màn hình hiện chỉ hỗ trợ Windows".to_string())
    }
}

/// Chuẩn hoá toạ độ kéo chuột (hỗ trợ kéo mọi hướng), kẹp trong biên `(max_w, max_h)`.
/// Trả về `None` nếu vùng chọn quá nhỏ (`< 4×4 px`).
pub fn normalize_selection_rect(
    x0: i32,
    y0: i32,
    x1: i32,
    y1: i32,
    max_w: u32,
    max_h: u32,
) -> Option<(u32, u32, u32, u32)> {
    if max_w == 0 || max_h == 0 {
        return None;
    }
    let max_x = max_w as i32;
    let max_y = max_h as i32;
    let left = x0.min(x1).clamp(0, max_x);
    let right = x0.max(x1).clamp(0, max_x);
    let top = y0.min(y1).clamp(0, max_y);
    let bottom = y0.max(y1).clamp(0, max_y);
    let w = (right - left).max(0) as u32;
    let h = (bottom - top).max(0) as u32;
    if w < 4 || h < 4 {
        return None;
    }
    Some((left as u32, top as u32, w, h))
}

/// Cắt một vùng `(rx, ry, rw, rh)` từ bộ đệm BGRA top-down và chuyển đổi đồng thời sang
/// `(rgb_bytes, rgba_bytes)` để vừa mã hoá JPEG vừa đẩy lên Clipboard.
pub fn crop_bgra_to_rgb_and_rgba(
    bgra: &[u8],
    src_w: u32,
    src_h: u32,
    rx: u32,
    ry: u32,
    rw: u32,
    rh: u32,
) -> Result<(Vec<u8>, Vec<u8>), String> {
    if rw == 0 || rh == 0 || rx + rw > src_w || ry + rh > src_h {
        return Err("Vùng cắt vượt ra ngoài kích thước khung hình".to_string());
    }
    let expected = (src_w as usize)
        .checked_mul(src_h as usize)
        .and_then(|px| px.checked_mul(4))
        .ok_or_else(|| "Kích thước ảnh chụp vượt quá giới hạn bộ nhớ".to_string())?;
    if bgra.len() < expected {
        return Err("Dữ liệu khung hình GDI không đủ byte".to_string());
    }

    let pixel_count = (rw as usize) * (rh as usize);
    let mut rgb = Vec::with_capacity(pixel_count * 3);
    let mut rgba = Vec::with_capacity(pixel_count * 4);
    let src_stride = (src_w as usize) * 4;

    for row in 0..(rh as usize) {
        let row_off = ((ry as usize) + row) * src_stride + (rx as usize) * 4;
        let row_slice = &bgra[row_off..row_off + (rw as usize) * 4];
        for px in row_slice.chunks_exact(4) {
            let b = px[0];
            let g = px[1];
            let r = px[2];
            rgb.push(r);
            rgb.push(g);
            rgb.push(b);
            rgba.push(r);
            rgba.push(g);
            rgba.push(b);
            rgba.push(255);
        }
    }
    Ok((rgb, rgba))
}

/// Lưu dữ liệu RGB ra tệp `.jpg` chất lượng 92% trong thư mục tạm của DPChat và dọn ảnh cũ >24h.
fn save_rgb_as_jpg(rgb: &[u8], width: u32, height: u32) -> Result<PathBuf, String> {
    let dir = std::env::temp_dir().join("dpchat-screenshots");
    std::fs::create_dir_all(&dir).map_err(|e| format!("Không tạo được thư mục tạm: {e}"))?;
    cleanup_old_screenshots(&dir, Duration::from_secs(24 * 3600));

    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0);
    let path = dir.join(format!("DPChat_Capture_{stamp}.jpg"));

    let mut file = std::fs::File::create(&path)
        .map_err(|e| format!("Không tạo được tệp ảnh chụp: {e}"))?;
    let mut enc = image::codecs::jpeg::JpegEncoder::new_with_quality(&mut file, 92);
    enc.encode(rgb, width, height, image::ExtendedColorType::Rgb8)
        .map_err(|e| format!("Lỗi nén ảnh JPEG: {e}"))?;

    Ok(path)
}

fn cleanup_old_screenshots(dir: &Path, max_age: Duration) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    let now = SystemTime::now();
    for entry in entries.flatten() {
        let path = entry.path();
        if !path.is_file() {
            continue;
        }
        let Ok(meta) = entry.metadata() else {
            continue;
        };
        let Ok(modified) = meta.modified() else {
            continue;
        };
        if now.duration_since(modified).unwrap_or_default() > max_age {
            let _ = std::fs::remove_file(path);
        }
    }
}

#[cfg(target_os = "windows")]
mod win32_impl {
    use super::*;
    use std::ffi::c_void;
    use std::ptr::{null, null_mut};
    use std::sync::Once;

    use windows_sys::core::BOOL;
    use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, RECT, TRUE, WPARAM};
    use windows_sys::Win32::Graphics::Gdi::{
        BeginPaint, BitBlt, CreateCompatibleBitmap, CreateCompatibleDC, CreateDIBSection,
        CreatePen, DeleteDC, DeleteObject, EndPaint, EnumDisplayMonitors, GetDC, GetDIBits,
        GetMonitorInfoW, GetStockObject, InvalidateRect, ReleaseDC, Rectangle, SelectObject,
        SetBkColor, SetBkMode, SetTextColor, TextOutW, BITMAPINFO, BITMAPINFOHEADER, BI_RGB,
        CAPTUREBLT, DIB_RGB_COLORS, HBITMAP, HDC, HMONITOR, MONITORINFO, NULL_BRUSH, OPAQUE,
        PAINTSTRUCT, PS_SOLID, SRCCOPY,
    };
    use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
        ReleaseCapture, SetCapture, SetFocus, VK_ESCAPE,
    };
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GetMessageW,
        GetSystemMetrics, GetWindowLongPtrW, IsWindow, IsWindowVisible, LoadCursorW,
        PostQuitMessage, RegisterClassW, SetForegroundWindow, SetWindowLongPtrW, ShowWindow,
        TranslateMessage, CS_HREDRAW, CS_VREDRAW, GWLP_USERDATA, IDC_CROSS, MONITORINFOF_PRIMARY,
        MSG, SM_CXVIRTUALSCREEN, SM_CYVIRTUALSCREEN, SM_XVIRTUALSCREEN, SM_YVIRTUALSCREEN,
        SW_HIDE, SW_SHOW, WM_DESTROY, WM_ERASEBKGND, WM_KEYDOWN, WM_LBUTTONDOWN, WM_LBUTTONUP,
        WM_MOUSEMOVE, WM_PAINT, WM_RBUTTONDOWN, WNDCLASSW, WS_EX_TOOLWINDOW, WS_EX_TOPMOST,
        WS_POPUP, WS_VISIBLE,
    };

    /// Guard RAII đảm bảo cửa sổ DPChat luôn được hiện lại khi kết thúc hoặc huỷ chụp.
    struct WindowHideGuard {
        hwnd: HWND,
        hidden: bool,
    }

    impl WindowHideGuard {
        fn hide_if_needed(hide: bool, raw_hwnd: isize) -> Self {
            let hwnd = raw_hwnd as HWND;
            if hide && !hwnd.is_null() {
                // SAFETY: Kiểm tra `IsWindow` trước khi gọi `ShowWindow` trên HWND đã chụp từ cửa sổ chính.
                unsafe {
                    if IsWindow(hwnd) != 0 && IsWindowVisible(hwnd) != 0 {
                        ShowWindow(hwnd, SW_HIDE);
                        // Chờ DWM hoàn tất hiệu ứng ẩn cửa sổ trước khi chụp khung hình.
                        std::thread::sleep(Duration::from_millis(220));
                        return Self { hwnd, hidden: true };
                    }
                }
            } else {
                // Chờ ngắn để menu nổi trong khung chat kịp đóng sạch trước khi chụp kèm cửa sổ.
                std::thread::sleep(Duration::from_millis(80));
            }
            Self {
                hwnd: null_mut(),
                hidden: false,
            }
        }
    }

    impl Drop for WindowHideGuard {
        fn drop(&mut self) {
            if self.hidden && !self.hwnd.is_null() {
                // SAFETY: `self.hwnd` đã được xác nhận hợp lệ khi ẩn; Win32 bỏ qua an toàn nếu cửa sổ đã đóng trong lúc chờ.
                unsafe {
                    ShowWindow(self.hwnd, SW_SHOW);
                    SetForegroundWindow(self.hwnd);
                }
            }
        }
    }

    pub fn list_monitors() -> Vec<MonitorInfo> {
        unsafe extern "system" fn enum_proc(
            hmon: HMONITOR,
            _hdc: HDC,
            _lprc: *mut RECT,
            data: LPARAM,
        ) -> BOOL {
            let list = &mut *(data as *mut Vec<MonitorInfo>);
            let mut info: MONITORINFO = std::mem::zeroed();
            info.cbSize = std::mem::size_of::<MONITORINFO>() as u32;
            if GetMonitorInfoW(hmon, &mut info) != 0 {
                let r = info.rcMonitor;
                let w = (r.right - r.left).max(0) as u32;
                let h = (r.bottom - r.top).max(0) as u32;
                if w > 0 && h > 0 {
                    list.push(MonitorInfo {
                        index: 0,
                        x: r.left,
                        y: r.top,
                        width: w,
                        height: h,
                        is_primary: (info.dwFlags & MONITORINFOF_PRIMARY) != 0,
                    });
                }
            }
            TRUE
        }

        let mut list: Vec<MonitorInfo> = Vec::new();
        // SAFETY: `EnumDisplayMonitors` gọi đồng bộ `enum_proc` trong phạm vi hàm này nên `&mut list` luôn hợp lệ và không alias.
        unsafe {
            EnumDisplayMonitors(
                null_mut(),
                null(),
                Some(enum_proc),
                (&mut list as *mut Vec<MonitorInfo>) as LPARAM,
            );
        }
        // Xếp màn hình chính lên đầu, các màn phụ theo thứ tự trái -> phải, trên -> dưới.
        list.sort_by_key(|m| (!m.is_primary, m.x, m.y));
        for (i, m) in list.iter_mut().enumerate() {
            m.index = i + 1;
        }
        list
    }

    pub fn capture_screen(
        mode: CaptureMode,
        hide_app_window: bool,
        app_hwnd: isize,
    ) -> Result<CaptureOutcome, String> {
        let _guard = WindowHideGuard::hide_if_needed(hide_app_window, app_hwnd);

        match mode {
            CaptureMode::Monitor {
                x,
                y,
                width,
                height,
            } => {
                let bgra = capture_rect_bgra(x, y, width, height)?;
                let (rgb, rgba) =
                    crop_bgra_to_rgb_and_rgba(&bgra, width, height, 0, 0, width, height)?;
                let path = save_rgb_as_jpg(&rgb, width, height)?;
                Ok(CaptureOutcome::Captured(CapturedScreenshot {
                    path: path.to_string_lossy().to_string(),
                    width,
                    height,
                    rgba,
                }))
            }
            CaptureMode::AllMonitors => {
                let (vx, vy, vw, vh) = virtual_screen_rect()?;
                let bgra = capture_rect_bgra(vx, vy, vw, vh)?;
                let (rgb, rgba) = crop_bgra_to_rgb_and_rgba(&bgra, vw, vh, 0, 0, vw, vh)?;
                let path = save_rgb_as_jpg(&rgb, vw, vh)?;
                Ok(CaptureOutcome::Captured(CapturedScreenshot {
                    path: path.to_string_lossy().to_string(),
                    width: vw,
                    height: vh,
                    rgba,
                }))
            }
            CaptureMode::Region => {
                let (vx, vy, vw, vh) = virtual_screen_rect()?;
                let bgra = capture_rect_bgra(vx, vy, vw, vh)?;
                let Some((rx, ry, rw, rh)) = select_region_overlay(vx, vy, vw, vh, &bgra)? else {
                    return Ok(CaptureOutcome::Cancelled);
                };
                let (rgb, rgba) = crop_bgra_to_rgb_and_rgba(&bgra, vw, vh, rx, ry, rw, rh)?;
                let path = save_rgb_as_jpg(&rgb, rw, rh)?;
                Ok(CaptureOutcome::Captured(CapturedScreenshot {
                    path: path.to_string_lossy().to_string(),
                    width: rw,
                    height: rh,
                    rgba,
                }))
            }
        }
    }

    fn virtual_screen_rect() -> Result<(i32, i32, u32, u32), String> {
        // SAFETY: `GetSystemMetrics` chỉ truy vấn hằng số thông số màn hình Win32, không nhận con trỏ.
        unsafe {
            let x = GetSystemMetrics(SM_XVIRTUALSCREEN);
            let y = GetSystemMetrics(SM_YVIRTUALSCREEN);
            let w = GetSystemMetrics(SM_CXVIRTUALSCREEN);
            let h = GetSystemMetrics(SM_CYVIRTUALSCREEN);
            if w <= 0 || h <= 0 {
                return Err("Không lấy được kích thước màn hình Windows".to_string());
            }
            Ok((x, y, w as u32, h as u32))
        }
    }

    /// Chụp một hình chữ nhật trên desktop Windows trả về bộ đệm BGRA top-down.
    fn capture_rect_bgra(x: i32, y: i32, width: u32, height: u32) -> Result<Vec<u8>, String> {
        if width == 0 || height == 0 {
            return Err("Kích thước vùng chụp không hợp lệ".to_string());
        }
        // SAFETY: Mọi handle GDI (`screen_dc`, `mem_dc`, `bmp`, `old`) đều được kiểm tra null và giải phóng đầy đủ trước khi thoát; `buf` cấp phát đủ `width * height * 4` byte cho `GetDIBits` 32bpp.
        unsafe {
            let screen_dc = GetDC(null_mut());
            if screen_dc.is_null() {
                return Err("GetDC màn hình thất bại".to_string());
            }
            let mem_dc = CreateCompatibleDC(screen_dc);
            if mem_dc.is_null() {
                ReleaseDC(null_mut(), screen_dc);
                return Err("CreateCompatibleDC thất bại".to_string());
            }
            let bmp = CreateCompatibleBitmap(screen_dc, width as i32, height as i32);
            if bmp.is_null() {
                DeleteDC(mem_dc);
                ReleaseDC(null_mut(), screen_dc);
                return Err("CreateCompatibleBitmap thất bại".to_string());
            }
            let old = SelectObject(mem_dc, bmp as _);
            let ok = BitBlt(
                mem_dc,
                0,
                0,
                width as i32,
                height as i32,
                screen_dc,
                x,
                y,
                SRCCOPY | CAPTUREBLT,
            );

            let mut bmi: BITMAPINFO = std::mem::zeroed();
            bmi.bmiHeader = BITMAPINFOHEADER {
                biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: width as i32,
                // Giá trị âm để nhận dữ liệu top-down (hàng 0 là mép trên).
                biHeight: -(height as i32),
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB,
                biSizeImage: 0,
                biXPelsPerMeter: 0,
                biYPelsPerMeter: 0,
                biClrUsed: 0,
                biClrImportant: 0,
            };

            let mut buf = vec![0u8; (width as usize) * (height as usize) * 4];
            let lines = if ok != 0 {
                GetDIBits(
                    mem_dc,
                    bmp,
                    0,
                    height,
                    buf.as_mut_ptr() as *mut c_void,
                    &mut bmi,
                    DIB_RGB_COLORS,
                )
            } else {
                0
            };

            SelectObject(mem_dc, old);
            DeleteObject(bmp as _);
            DeleteDC(mem_dc);
            ReleaseDC(null_mut(), screen_dc);

            if ok == 0 || lines == 0 {
                return Err("Không chụp được khung hình màn hình (BitBlt/GetDIBits)".to_string());
            }
            Ok(buf)
        }
    }

    struct DibSurface {
        dc: HDC,
        bmp: HBITMAP,
        old: *mut c_void,
    }

    impl DibSurface {
        /// Tạo memory DC và DIB section 32bpp top-down.
        ///
        /// # Safety
        ///
        /// - `ref_dc` phải là `HDC` hợp lệ còn sống trong suốt lời gọi.
        /// - Nếu `src_bgra` là `Some(src)`, độ dài `src` phải đạt tối thiểu `width * height * 4` byte.
        unsafe fn create_from_bgra(
            ref_dc: HDC,
            width: u32,
            height: u32,
            src_bgra: Option<&[u8]>,
            dim_percent: Option<u32>,
        ) -> Result<Self, String> {
            let dc = CreateCompatibleDC(ref_dc);
            if dc.is_null() {
                return Err("Không tạo được memory DC cho lớp phủ".to_string());
            }
            let mut bmi: BITMAPINFO = std::mem::zeroed();
            bmi.bmiHeader = BITMAPINFOHEADER {
                biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: width as i32,
                biHeight: -(height as i32),
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB,
                biSizeImage: 0,
                biXPelsPerMeter: 0,
                biYPelsPerMeter: 0,
                biClrUsed: 0,
                biClrImportant: 0,
            };
            let mut bits: *mut c_void = null_mut();
            let bmp = CreateDIBSection(dc, &bmi, DIB_RGB_COLORS, &mut bits, null_mut(), 0);
            if bmp.is_null() || bits.is_null() {
                if !bmp.is_null() {
                    DeleteObject(bmp as _);
                }
                DeleteDC(dc);
                return Err("CreateDIBSection cho lớp phủ thất bại".to_string());
            }
            let old = SelectObject(dc, bmp as _);
            if let Some(src) = src_bgra {
                let len = (width as usize) * (height as usize) * 4;
                let dst = std::slice::from_raw_parts_mut(bits as *mut u8, len);
                if let Some(pct) = dim_percent {
                    for (d, s) in dst.chunks_exact_mut(4).zip(src.chunks_exact(4)) {
                        d[0] = ((s[0] as u32 * pct) / 100) as u8;
                        d[1] = ((s[1] as u32 * pct) / 100) as u8;
                        d[2] = ((s[2] as u32 * pct) / 100) as u8;
                        d[3] = 255;
                    }
                } else {
                    dst.copy_from_slice(&src[..len]);
                }
            }
            Ok(Self { dc, bmp, old })
        }
    }

    impl Drop for DibSurface {
        fn drop(&mut self) {
            // SAFETY: `self.dc`, `self.bmp`, `self.old` được tạo đồng bộ bởi `create_from_bgra` và giải phóng theo đúng thứ tự GDI (bỏ chọn bitmap trước khi xoá bitmap và DC).
            unsafe {
                if !self.dc.is_null() {
                    SelectObject(self.dc, self.old);
                    DeleteObject(self.bmp as _);
                    DeleteDC(self.dc);
                }
            }
        }
    }

    struct OverlayState {
        width: u32,
        height: u32,
        hint_anchor_x: i32,
        hint_anchor_y: i32,
        orig: DibSurface,
        dim: DibSurface,
        back: DibSurface,
        dragging: bool,
        start_x: i32,
        start_y: i32,
        curr_x: i32,
        curr_y: i32,
        selection: Option<(u32, u32, u32, u32)>,
    }

    fn utf16_null(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }

    fn sign_extend_i16(v: usize) -> i32 {
        (v as u16) as i16 as i32
    }

    fn rgb_colorref(r: u8, g: u8, b: u8) -> u32 {
        (r as u32) | ((g as u32) << 8) | ((b as u32) << 16)
    }

    /// Mở cửa sổ lớp phủ Win32 toàn màn hình để người dùng kéo chuột khoanh vùng chọn.
    fn select_region_overlay(
        vx: i32,
        vy: i32,
        vw: u32,
        vh: u32,
        bgra: &[u8],
    ) -> Result<Option<(u32, u32, u32, u32)>, String> {
        static REGISTER_ONCE: Once = Once::new();
        let class_name = utf16_null("DPChatScreenshotOverlay");
        let title = utf16_null("DPChat Screenshot");

        // SAFETY: Đăng ký class cửa sổ Win32 1 lần, tạo và giải phóng `screen_dc` + 3 `DibSurface` RAII, đồng thời giữ `Box<OverlayState>` sống trọn vòng đời message loop trước khi huỷ cửa sổ.
        unsafe {
            let hinst = GetModuleHandleW(null());
            REGISTER_ONCE.call_once(|| {
                let wc = WNDCLASSW {
                    style: CS_HREDRAW | CS_VREDRAW,
                    lpfnWndProc: Some(overlay_wnd_proc),
                    cbClsExtra: 0,
                    cbWndExtra: 0,
                    hInstance: hinst,
                    hIcon: null_mut(),
                    hCursor: LoadCursorW(null_mut(), IDC_CROSS),
                    hbrBackground: null_mut(),
                    lpszMenuName: null(),
                    lpszClassName: class_name.as_ptr(),
                };
                RegisterClassW(&wc);
            });

            let screen_dc = GetDC(null_mut());
            if screen_dc.is_null() {
                return Err("Không lấy được DC để vẽ lớp phủ chọn vùng".to_string());
            }
            let orig = DibSurface::create_from_bgra(screen_dc, vw, vh, Some(bgra), None);
            let dim = DibSurface::create_from_bgra(screen_dc, vw, vh, Some(bgra), Some(52));
            let back = DibSurface::create_from_bgra(screen_dc, vw, vh, None, None);
            ReleaseDC(null_mut(), screen_dc);

            let (orig, dim, back) = (orig?, dim?, back?);

            // Đặt thanh hướng dẫn ở mép trên giữa màn hình chính.
            let monitors = list_monitors();
            let (hint_x, hint_y) = monitors
                .first()
                .map(|m| (m.x - vx + (m.width as i32) / 2, m.y - vy + 24))
                .unwrap_or(((vw as i32) / 2, 24));

            let mut state = Box::new(OverlayState {
                width: vw,
                height: vh,
                hint_anchor_x: hint_x,
                hint_anchor_y: hint_y,
                orig,
                dim,
                back,
                dragging: false,
                start_x: 0,
                start_y: 0,
                curr_x: 0,
                curr_y: 0,
                selection: None,
            });

            let hwnd = CreateWindowExW(
                WS_EX_TOPMOST | WS_EX_TOOLWINDOW,
                class_name.as_ptr(),
                title.as_ptr(),
                WS_POPUP | WS_VISIBLE,
                vx,
                vy,
                vw as i32,
                vh as i32,
                null_mut(),
                null_mut(),
                hinst,
                null(),
            );
            if hwnd.is_null() {
                return Err("Không tạo được cửa sổ lớp phủ chụp màn hình".to_string());
            }

            SetWindowLongPtrW(
                hwnd,
                GWLP_USERDATA,
                (&mut *state as *mut OverlayState) as isize,
            );
            ShowWindow(hwnd, SW_SHOW);
            SetForegroundWindow(hwnd);
            SetFocus(hwnd);
            InvalidateRect(hwnd, null(), 0);

            let mut msg: MSG = std::mem::zeroed();
            while GetMessageW(&mut msg, null_mut(), 0, 0) > 0 {
                TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }

            Ok(state.selection)
        }
    }

    unsafe extern "system" fn overlay_wnd_proc(
        hwnd: HWND,
        msg: u32,
        wparam: WPARAM,
        lparam: LPARAM,
    ) -> LRESULT {
        let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut OverlayState;

        match msg {
            WM_ERASEBKGND => 1,
            WM_PAINT => {
                let mut ps: PAINTSTRUCT = std::mem::zeroed();
                let hdc = BeginPaint(hwnd, &mut ps);
                if !ptr.is_null() {
                    let st = &*ptr;
                    let w = st.width as i32;
                    let h = st.height as i32;
                    // 1. Phủ nền tối toàn màn hình vào backbuffer.
                    BitBlt(st.back.dc, 0, 0, w, h, st.dim.dc, 0, 0, SRCCOPY);

                    // 2. Nếu đang kéo chọn, vẽ sáng vùng chọn + khung xanh + nhãn kích thước.
                    if st.dragging {
                        if let Some((rx, ry, rw, rh)) = normalize_selection_rect(
                            st.start_x, st.start_y, st.curr_x, st.curr_y, st.width, st.height,
                        ) {
                            BitBlt(
                                st.back.dc,
                                rx as i32,
                                ry as i32,
                                rw as i32,
                                rh as i32,
                                st.orig.dc,
                                rx as i32,
                                ry as i32,
                                SRCCOPY,
                            );

                            let pen = CreatePen(PS_SOLID, 2, rgb_colorref(0x0b, 0x7c, 0xff));
                            let old_pen = SelectObject(st.back.dc, pen as _);
                            let old_brush =
                                SelectObject(st.back.dc, GetStockObject(NULL_BRUSH));
                            Rectangle(
                                st.back.dc,
                                rx as i32,
                                ry as i32,
                                (rx + rw) as i32,
                                (ry + rh) as i32,
                            );
                            SelectObject(st.back.dc, old_brush);
                            SelectObject(st.back.dc, old_pen);
                            DeleteObject(pen as _);

                            let label = format!("  {rw} × {rh} px  ");
                            let wide: Vec<u16> = label.encode_utf16().collect();
                            let tx = rx as i32;
                            let ty = if ry >= 26 {
                                (ry as i32) - 24
                            } else {
                                (ry as i32) + 6
                            };
                            SetBkMode(st.back.dc, OPAQUE as i32);
                            SetBkColor(st.back.dc, rgb_colorref(15, 23, 42));
                            SetTextColor(st.back.dc, rgb_colorref(255, 255, 255));
                            TextOutW(st.back.dc, tx, ty, wide.as_ptr(), wide.len() as i32);
                        }
                    } else {
                        let hint = "  Kéo chuột để chọn vùng chụp · Esc hoặc chuột phải để huỷ  ";
                        let wide: Vec<u16> = hint.encode_utf16().collect();
                        let approx_w = (wide.len() as i32) * 7;
                        let tx = (st.hint_anchor_x - approx_w / 2).max(16);
                        let ty = st.hint_anchor_y.max(12);
                        SetBkMode(st.back.dc, OPAQUE as i32);
                        SetBkColor(st.back.dc, rgb_colorref(15, 23, 42));
                        SetTextColor(st.back.dc, rgb_colorref(241, 245, 249));
                        TextOutW(st.back.dc, tx, ty, wide.as_ptr(), wide.len() as i32);
                    }

                    // 3. Đẩy backbuffer ra màn hình một lần duy nhất (không nhấp nháy).
                    BitBlt(hdc, 0, 0, w, h, st.back.dc, 0, 0, SRCCOPY);
                }
                EndPaint(hwnd, &ps);
                0
            }
            WM_LBUTTONDOWN => {
                if !ptr.is_null() {
                    let st = &mut *ptr;
                    let x = sign_extend_i16((lparam as usize) & 0xffff);
                    let y = sign_extend_i16(((lparam as usize) >> 16) & 0xffff);
                    st.dragging = true;
                    st.start_x = x;
                    st.start_y = y;
                    st.curr_x = x;
                    st.curr_y = y;
                    SetCapture(hwnd);
                    InvalidateRect(hwnd, null(), 0);
                }
                0
            }
            WM_MOUSEMOVE => {
                if !ptr.is_null() {
                    let st = &mut *ptr;
                    if st.dragging {
                        let x = sign_extend_i16((lparam as usize) & 0xffff);
                        let y = sign_extend_i16(((lparam as usize) >> 16) & 0xffff);
                        st.curr_x = x;
                        st.curr_y = y;
                        InvalidateRect(hwnd, null(), 0);
                    }
                }
                0
            }
            WM_LBUTTONUP => {
                if !ptr.is_null() {
                    let st = &mut *ptr;
                    if st.dragging {
                        let x = sign_extend_i16((lparam as usize) & 0xffff);
                        let y = sign_extend_i16(((lparam as usize) >> 16) & 0xffff);
                        st.curr_x = x;
                        st.curr_y = y;
                        st.dragging = false;
                        ReleaseCapture();
                        st.selection = normalize_selection_rect(
                            st.start_x, st.start_y, st.curr_x, st.curr_y, st.width, st.height,
                        );
                        DestroyWindow(hwnd);
                    }
                }
                0
            }
            WM_RBUTTONDOWN => {
                if !ptr.is_null() {
                    let st = &mut *ptr;
                    st.selection = None;
                    if st.dragging {
                        st.dragging = false;
                        ReleaseCapture();
                    }
                }
                DestroyWindow(hwnd);
                0
            }
            WM_KEYDOWN => {
                if wparam == VK_ESCAPE as WPARAM {
                    if !ptr.is_null() {
                        let st = &mut *ptr;
                        st.selection = None;
                        if st.dragging {
                            st.dragging = false;
                            ReleaseCapture();
                        }
                    }
                    DestroyWindow(hwnd);
                    return 0;
                }
                DefWindowProcW(hwnd, msg, wparam, lparam)
            }
            WM_DESTROY => {
                PostQuitMessage(0);
                0
            }
            _ => DefWindowProcW(hwnd, msg, wparam, lparam),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalize_selection_handles_reverse_drag_and_clamping() {
        // Kéo ngược từ dưới-phải lên trên-trái
        assert_eq!(
            normalize_selection_rect(300, 250, 100, 50, 1920, 1080),
            Some((100, 50, 200, 200))
        );
        // Vượt biên âm / dương được kẹp an toàn
        assert_eq!(
            normalize_selection_rect(-20, -10, 50, 60, 100, 100),
            Some((0, 0, 50, 60))
        );
        // Vùng quá nhỏ (< 4px) coi như huỷ
        assert_eq!(normalize_selection_rect(10, 10, 12, 50, 100, 100), None);
        assert_eq!(normalize_selection_rect(10, 10, 50, 13, 100, 100), None);
    }

    #[test]
    fn crop_bgra_converts_channel_order_correctly() {
        // Ảnh 2×2 BGRA:
        // (0,0) = B=10, G=20, R=30, A=255
        // (1,0) = B=40, G=50, R=60, A=255
        // (0,1) = B=70, G=80, R=90, A=255
        // (1,1) = B=100, G=110, R=120, A=255
        let bgra = vec![
            10, 20, 30, 255, 40, 50, 60, 255, 70, 80, 90, 255, 100, 110, 120, 255,
        ];
        let (rgb, rgba) = crop_bgra_to_rgb_and_rgba(&bgra, 2, 2, 1, 1, 1, 1).unwrap();
        assert_eq!(rgb, vec![120, 110, 100]);
        assert_eq!(rgba, vec![120, 110, 100, 255]);
    }
}
