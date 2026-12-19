//! Tự động quét toàn ổ cứng và nhập dữ liệu từ thư mục Zalo cũ vào DPChat:
//! - Hỗ trợ cả thư mục DPChat / DPChat cũ (`zalo-lite.db`, `files\`, `thumbs\`)
//!   lẫn thư mục Zalo PC chính thức (`Zalo Received Files`, `ZaloPC`, `ZaloData`).
//! - An toàn tuyệt đối: chỉ sao chép & gộp sang thư mục dữ liệu DPChat hiện tại,
//!   không xoá hay chỉnh sửa dữ liệu gốc; có chống trùng lặp theo tên + kích thước.

use std::collections::{HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use crate::db::{Db, LocalFileRow};

/// Phân loại nguồn dữ liệu Zalo cũ phát hiện được.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LegacySourceKind {
    /// Thư mục dữ liệu DPChat hoặc DPChat cũ (có `zalo-lite.db`, `files\`, `thumbs\`).
    DpChatData,
    /// Thư mục `Zalo Received Files` (hoặc thư mục chứa ảnh/video/tài liệu Zalo cũ).
    ZaloReceivedFiles,
    /// Thư mục dữ liệu ứng dụng Zalo PC chính thức (`ZaloPC` / `ZaloData`).
    ZaloPcData,
}

/// Một nguồn dữ liệu Zalo cũ tìm thấy trên ổ cứng hoặc do người dùng chọn thủ công.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DiscoveredLegacySource {
    pub id: String,
    pub path: String,
    pub kind: LegacySourceKind,
    pub db_files: Vec<String>,
    pub media_file_count: usize,
    pub total_bytes: u64,
    pub selected: bool,
}

/// Tiến độ trong lúc quét ổ cứng.
#[derive(Clone, Debug)]
pub struct ScanProgress {
    pub current_location: String,
    pub dirs_scanned: usize,
    pub found_count: usize,
}

/// Thống kê gộp một tệp `zalo-lite.db`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct LegacyDbMergeStats {
    pub messages_imported: usize,
    pub conversations_imported: usize,
    pub contacts_imported: usize,
    pub todos_imported: usize,
}

/// Báo cáo tổng hợp sau khi hoàn tất nhập dữ liệu.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ImportReport {
    pub messages_imported: usize,
    pub conversations_imported: usize,
    pub contacts_imported: usize,
    pub todos_imported: usize,
    pub files_copied: usize,
    pub files_skipped: usize,
    pub bytes_copied: u64,
    pub warnings: Vec<String>,
}

/// Tiến độ trong lúc đang sao chép & gộp dữ liệu.
#[derive(Clone, Debug)]
pub struct ImportProgress {
    pub current_item: String,
    pub files_copied: usize,
    pub messages_imported: usize,
}

/// Danh sách tên thư mục hệ thống / phát triển bỏ qua khi quét sâu toàn ổ cứng.
const SKIP_DIR_NAMES: &[&str] = &[
    "windows",
    "program files",
    "program files (x86)",
    "programdata",
    "$recycle.bin",
    "system volume information",
    "recovery",
    "perflogs",
    "msocache",
    "winsxs",
    "node_modules",
    ".git",
    ".hg",
    ".svn",
    "target",
    "__pycache__",
    ".venv",
    "venv",
    ".cargo",
    ".rustup",
    "temp",
    "tmp",
    "cache",
    "code cache",
    "gpucache",
    "dawncache",
    "shadercache",
    "crashpad",
    "indexeddb",
    "local storage",
    "session storage",
    "blob_storage",
    "service worker",
    "graphify-out",
];

/// Phần mở rộng tệp media/tài liệu hợp lệ khi nhập từ `ZaloPC` / `Zalo Received Files`.
const IMPORTABLE_EXTS: &[&str] = &[
    // Ảnh
    "jpg", "jpeg", "png", "gif", "webp", "bmp", "heic", "heif", "avif", "jxl", "tif", "tiff",
    "svg", "ico", // Video & âm thanh
    "mp4", "mov", "mkv", "avi", "webm", "wmv", "m4v", "3gp", "mp3", "wav", "m4a", "aac", "ogg",
    "flac", "opus", // Tài liệu & nén
    "pdf", "doc", "docx", "xls", "xlsx", "ppt", "pptx", "txt", "csv", "rtf", "odt", "ods", "zip",
    "rar", "7z", "tar", "gz", "json", "xml",
];

/// Chuẩn hoá đường dẫn để so sánh chống trùng / loại trừ thư mục đang chạy.
fn norm_path_key(p: &Path) -> String {
    let canon = std::fs::canonicalize(p).unwrap_or_else(|_| p.to_path_buf());
    let s = canon.to_string_lossy().to_string();
    let trimmed = s.strip_prefix(r"\\?\").unwrap_or(&s);
    if cfg!(windows) {
        trimmed.trim_end_matches(['\\', '/']).to_ascii_lowercase()
    } else {
        trimmed.trim_end_matches('/').to_string()
    }
}

fn is_under_excluded(path: &Path, excluded_norm: Option<&str>) -> bool {
    let Some(ex) = excluded_norm else {
        return false;
    };
    let k = norm_path_key(path);
    k == ex || k.starts_with(&format!("{ex}\\")) || k.starts_with(&format!("{ex}/"))
}

fn is_importable_media_file(path: &Path) -> bool {
    let Some(ext) = path.extension().and_then(|e| e.to_str()) else {
        return false;
    };
    let lower = ext.to_ascii_lowercase();
    IMPORTABLE_EXTS.contains(&lower.as_str())
}

fn classify_file_kind(path: &Path) -> &'static str {
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .map(|s| s.to_ascii_lowercase())
        .unwrap_or_default();
    match ext.as_str() {
        "jpg" | "jpeg" | "png" | "gif" | "webp" | "bmp" | "heic" | "heif" | "avif" | "jxl"
        | "tif" | "tiff" | "svg" => "image",
        "mp4" | "mov" | "mkv" | "avi" | "webm" | "wmv" | "m4v" | "3gp" => "video",
        "mp3" | "wav" | "m4a" | "aac" | "ogg" | "flac" | "opus" => "voice",
        _ => "file",
    }
}

/// Liệt kê các ổ đĩa cố định và di động trên Windows (bỏ qua ổ CD/DVD và ổ mạng tránh treo).
pub fn list_scannable_drives() -> Vec<PathBuf> {
    #[cfg(target_os = "windows")]
    {
        extern "system" {
            fn GetLogicalDrives() -> u32;
            fn GetDriveTypeW(lp_root_path_name: *const u16) -> u32;
        }
        const DRIVE_REMOVABLE: u32 = 2;
        const DRIVE_FIXED: u32 = 3;

        // SAFETY: `GetLogicalDrives` không nhận con trỏ và trả về bitmask 26 ổ đĩa logic của Windows.
        let mask = unsafe { GetLogicalDrives() };
        let mut drives = Vec::new();
        for i in 0..26u32 {
            if (mask & (1 << i)) == 0 {
                continue;
            }
            let letter = (b'A' + i as u8) as char;
            let root = format!("{letter}:\\");
            let wide: Vec<u16> = root.encode_utf16().chain(std::iter::once(0)).collect();
            // SAFETY: `wide` là chuỗi UTF-16 kết thúc bằng NUL hợp lệ trong suốt lời gọi `GetDriveTypeW`.
            let dtype = unsafe { GetDriveTypeW(wide.as_ptr()) };
            if dtype == DRIVE_FIXED || dtype == DRIVE_REMOVABLE {
                drives.push(PathBuf::from(root));
            }
        }
        drives
    }
    #[cfg(not(target_os = "windows"))]
    {
        let mut roots = Vec::new();
        if let Some(home) = std::env::var_os("HOME") {
            roots.push(PathBuf::from(home));
        }
        roots
    }
}

/// Các thư mục mặc định phổ biến của Zalo PC và DPChat/DPChat cũ (ưu tiên quét trước).
fn well_known_legacy_paths() -> Vec<PathBuf> {
    let mut out = Vec::new();
    if let Ok(local) = std::env::var("LOCALAPPDATA") {
        let b = PathBuf::from(local);
        out.push(b.join("ZaloPC"));
        out.push(b.join("dpchat"));
        out.push(b.join("DPChat"));
        out.push(b.join("dpzalo"));
        out.push(b.join("DPZalo"));
    }
    if let Ok(roaming) = std::env::var("APPDATA") {
        let b = PathBuf::from(roaming);
        out.push(b.join("ZaloData"));
        out.push(b.join("dpchat"));
        out.push(b.join("DPChat"));
        out.push(b.join("dpzalo"));
        out.push(b.join("DPZalo"));
    }
    if let Ok(profile) = std::env::var("USERPROFILE") {
        let b = PathBuf::from(profile);
        out.push(b.join("Documents").join("Zalo Received Files"));
        out.push(b.join("Zalo Received Files"));
        out.push(b.join("Downloads").join("Zalo Received Files"));
    }
    out
}

/// Kiểm tra nhanh một thư mục có phải là nguồn dữ liệu Zalo cũ hay không (dùng khi quét tự động).
fn detect_source_kind(dir: &Path) -> Option<LegacySourceKind> {
    if !dir.is_dir() {
        return None;
    }
    // 1. Thư mục DPChat / DPChat cũ: có `zalo-lite.db` trực tiếp hoặc `accounts/<uid>/zalo-lite.db`.
    if dir.join("zalo-lite.db").is_file() {
        return Some(LegacySourceKind::DpChatData);
    }
    let accounts_dir = dir.join("accounts");
    if accounts_dir.is_dir() {
        if let Ok(rd) = std::fs::read_dir(&accounts_dir) {
            for ent in rd.flatten() {
                if ent.path().join("zalo-lite.db").is_file() {
                    return Some(LegacySourceKind::DpChatData);
                }
            }
        }
    }

    let name_lower = dir
        .file_name()
        .and_then(|s| s.to_str())
        .map(|s| s.to_ascii_lowercase())
        .unwrap_or_default();

    // 2. Thư mục Zalo Received Files
    if name_lower == "zalo received files" || name_lower == "zalo_received_files" {
        return Some(LegacySourceKind::ZaloReceivedFiles);
    }

    // 3. Thư mục ZaloPC / ZaloData của Zalo PC chính thức
    if name_lower == "zalopc" || name_lower == "zalodata" {
        return Some(LegacySourceKind::ZaloPcData);
    }

    None
}

/// Thu thập danh sách tệp DB và thống kê tệp media bên trong một nguồn Zalo cũ.
fn summarize_source(dir: &Path, kind: LegacySourceKind) -> Option<DiscoveredLegacySource> {
    let mut db_files = Vec::new();
    let mut media_count = 0usize;
    let mut total_bytes = 0u64;

    if kind == LegacySourceKind::DpChatData {
        let root_db = dir.join("zalo-lite.db");
        if root_db.is_file() {
            total_bytes += std::fs::metadata(&root_db).map(|m| m.len()).unwrap_or(0);
            db_files.push(root_db.to_string_lossy().to_string());
        }
        let accounts_dir = dir.join("accounts");
        if accounts_dir.is_dir() {
            if let Ok(rd) = std::fs::read_dir(&accounts_dir) {
                for ent in rd.flatten() {
                    let sub = ent.path();
                    let dbp = sub.join("zalo-lite.db");
                    if dbp.is_file() {
                        total_bytes += std::fs::metadata(&dbp).map(|m| m.len()).unwrap_or(0);
                        db_files.push(dbp.to_string_lossy().to_string());
                    }
                    count_media_recursive(&sub.join("files"), 4, &mut media_count, &mut total_bytes, false);
                    count_media_recursive(&sub.join("thumbs"), 2, &mut media_count, &mut total_bytes, false);
                }
            }
        }
        count_media_recursive(&dir.join("files"), 4, &mut media_count, &mut total_bytes, false);
        count_media_recursive(&dir.join("thumbs"), 2, &mut media_count, &mut total_bytes, false);
    } else {
        let filter_ext = kind == LegacySourceKind::ZaloPcData;
        count_media_recursive(dir, 6, &mut media_count, &mut total_bytes, filter_ext);
    }

    if db_files.is_empty() && media_count == 0 {
        return None;
    }

    let id = norm_path_key(dir);
    Some(DiscoveredLegacySource {
        id,
        path: dir.to_string_lossy().to_string(),
        kind,
        db_files,
        media_file_count: media_count,
        total_bytes,
        selected: true,
    })
}

fn count_media_recursive(
    root: &Path,
    max_depth: usize,
    count: &mut usize,
    bytes: &mut u64,
    strict_media_ext: bool,
) {
    if !root.is_dir() {
        return;
    }
    let mut stack = vec![(root.to_path_buf(), 0usize)];
    while let Some((cur, depth)) = stack.pop() {
        let Ok(rd) = std::fs::read_dir(&cur) else {
            continue;
        };
        for ent in rd.flatten() {
            let p = ent.path();
            let Ok(ft) = ent.file_type() else {
                continue;
            };
            if ft.is_symlink() {
                continue;
            }
            if ft.is_dir() {
                if depth < max_depth {
                    let name = ent.file_name().to_string_lossy().to_ascii_lowercase();
                    if !SKIP_DIR_NAMES.contains(&name.as_str()) {
                        stack.push((p, depth + 1));
                    }
                }
            } else if ft.is_file() {
                if strict_media_ext && !is_importable_media_file(&p) {
                    continue;
                }
                if !strict_media_ext {
                    // Bỏ qua file hệ thống tạm (.tmp, .db-wal, .db-shm, desktop.ini)
                    let name = ent.file_name().to_string_lossy().to_ascii_lowercase();
                    if name == "desktop.ini"
                        || name == "thumbs.db"
                        || name.ends_with(".tmp")
                        || name.ends_with("-wal")
                        || name.ends_with("-shm")
                    {
                        continue;
                    }
                }
                let sz = ent.metadata().map(|m| m.len()).unwrap_or(0);
                if sz > 0 {
                    *count += 1;
                    *bytes += sz;
                }
            }
        }
    }
}

/// Kiểm tra một thư mục do người dùng chọn thủ công (kể cả khi đặt tên tuỳ ý).
pub fn inspect_manual_folder(dir: &Path) -> Option<DiscoveredLegacySource> {
    if !dir.is_dir() {
        return None;
    }
    let kind = detect_source_kind(dir).unwrap_or(LegacySourceKind::ZaloReceivedFiles);
    summarize_source(dir, kind)
}

fn register_source(
    dir: &Path,
    kind: LegacySourceKind,
    excluded_norm: Option<&str>,
    seen_ids: &mut HashSet<String>,
    found: &mut Vec<DiscoveredLegacySource>,
) -> bool {
    if is_under_excluded(dir, excluded_norm) {
        return false;
    }
    let id = norm_path_key(dir);
    if seen_ids.contains(&id) {
        return true;
    }
    if let Some(src) = summarize_source(dir, kind) {
        seen_ids.insert(id);
        found.push(src);
        return true;
    }
    false
}

/// Quét toàn bộ các ổ đĩa cứng trên máy để tìm tất cả nguồn dữ liệu Zalo cũ.
/// - `exclude_dir`: thư mục dữ liệu DPChat hiện tại (bỏ qua để không tự nhập chính mình).
/// - `cancel`: cờ dừng quét bất cứ lúc nào.
pub fn scan_all_drives<F>(
    exclude_dir: Option<&Path>,
    cancel: Arc<AtomicBool>,
    mut on_progress: F,
) -> Vec<DiscoveredLegacySource>
where
    F: FnMut(ScanProgress),
{
    let excluded_norm = exclude_dir.map(norm_path_key);
    let mut found: Vec<DiscoveredLegacySource> = Vec::new();
    let mut seen_ids: HashSet<String> = HashSet::new();
    let mut dirs_scanned = 0usize;

    // Pha 1: Kiểm tra tức thì các vị trí chuẩn của Zalo PC & DPChat/DPChat
    for p in well_known_legacy_paths() {
        if cancel.load(Ordering::Relaxed) {
            return found;
        }
        if p.is_dir() {
            dirs_scanned += 1;
            if let Some(kind) = detect_source_kind(&p) {
                register_source(&p, kind, excluded_norm.as_deref(), &mut seen_ids, &mut found);
            }
        }
    }

    // Pha 2: Quét BFS toàn bộ các ổ đĩa cố định/di động (tối đa 5 cấp từ gốc ổ đĩa)
    const MAX_SCAN_DEPTH: usize = 5;
    let drives = list_scannable_drives();
    for drive in drives {
        if cancel.load(Ordering::Relaxed) {
            break;
        }
        on_progress(ScanProgress {
            current_location: drive.to_string_lossy().to_string(),
            dirs_scanned,
            found_count: found.len(),
        });

        let mut queue: VecDeque<(PathBuf, usize)> = VecDeque::new();
        queue.push_back((drive, 0));

        while let Some((cur, depth)) = queue.pop_front() {
            if cancel.load(Ordering::Relaxed) {
                break;
            }
            if is_under_excluded(&cur, excluded_norm.as_deref()) {
                continue;
            }

            dirs_scanned += 1;
            if dirs_scanned % 120 == 0 {
                on_progress(ScanProgress {
                    current_location: cur.to_string_lossy().to_string(),
                    dirs_scanned,
                    found_count: found.len(),
                });
            }

            if depth > 0 {
                if let Some(kind) = detect_source_kind(&cur) {
                    if register_source(
                        &cur,
                        kind,
                        excluded_norm.as_deref(),
                        &mut seen_ids,
                        &mut found,
                    ) {
                        // Đã nhận diện là 1 nguồn gốc Zalo -> không cần đi sâu thêm bên trong nó.
                        continue;
                    }
                }
            }

            if depth >= MAX_SCAN_DEPTH {
                continue;
            }

            let Ok(rd) = std::fs::read_dir(&cur) else {
                continue;
            };
            for ent in rd.flatten() {
                let Ok(ft) = ent.file_type() else {
                    continue;
                };
                if !ft.is_dir() || ft.is_symlink() {
                    continue;
                }
                let name = ent.file_name().to_string_lossy().to_ascii_lowercase();
                if SKIP_DIR_NAMES.contains(&name.as_str()) {
                    continue;
                }
                // Không bỏ qua thư mục `.` nói chung nếu là thư mục người dùng, nhưng bỏ qua `.cache`, `.vscode`, `.npm`...
                if name.starts_with('.') && name != ".dpchat" {
                    continue;
                }
                queue.push_back((ent.path(), depth + 1));
            }
        }
    }

    on_progress(ScanProgress {
        current_location: String::new(),
        dirs_scanned,
        found_count: found.len(),
    });
    found
}

/// Nhập các nguồn đã chọn vào thư mục dữ liệu & CSDL của tài khoản hiện tại.
/// Chỉ sao chép & gộp, tuyệt đối không xoá hay chỉnh sửa dữ liệu gốc.
pub fn import_legacy_sources<F>(
    sources: &[DiscoveredLegacySource],
    active_uid: &str,
    data_dir: &Path,
    db: &Db,
    cancel: Arc<AtomicBool>,
    mut on_progress: F,
) -> Result<ImportReport, String>
where
    F: FnMut(ImportProgress),
{
    let mut report = ImportReport::default();
    let target_account_dir = if active_uid.trim().is_empty() {
        data_dir.to_path_buf()
    } else {
        crate::db::account_dir(data_dir, active_uid.trim())
            .unwrap_or_else(|| data_dir.to_path_buf())
    };
    let target_files_dir = target_account_dir.join("files");
    let target_thumbs_dir = target_account_dir.join("thumbs");
    let _ = std::fs::create_dir_all(&target_files_dir);
    let _ = std::fs::create_dir_all(&target_thumbs_dir);

    let now_ms = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0);

    for (idx, src) in sources.iter().filter(|s| s.selected).enumerate() {
        if cancel.load(Ordering::Relaxed) {
            report
                .warnings
                .push("Đã dừng nhập dữ liệu theo yêu cầu người dùng.".to_string());
            break;
        }
        let src_root = Path::new(&src.path);
        if !src_root.is_dir() {
            report
                .warnings
                .push(format!("Bỏ qua thư mục không còn tồn tại: {}", src.path));
            continue;
        }

        match src.kind {
            LegacySourceKind::DpChatData => {
                // 1. Gộp toàn bộ `zalo-lite.db` tìm thấy trong nguồn DPChat/DPChat cũ
                for db_path_str in &src.db_files {
                    if cancel.load(Ordering::Relaxed) {
                        break;
                    }
                    on_progress(ImportProgress {
                        current_item: format!("Gộp CSDL: {db_path_str}"),
                        files_copied: report.files_copied,
                        messages_imported: report.messages_imported,
                    });
                    match db.merge_legacy_db_file(
                        Path::new(db_path_str),
                        if active_uid.trim().is_empty() {
                            None
                        } else {
                            Some(active_uid.trim())
                        },
                    ) {
                        Ok(st) => {
                            report.messages_imported += st.messages_imported;
                            report.conversations_imported += st.conversations_imported;
                            report.contacts_imported += st.contacts_imported;
                            report.todos_imported += st.todos_imported;
                        }
                        Err(err) => {
                            report.warnings.push(format!("{db_path_str}: {err}"));
                        }
                    }
                }

                // 2. Sao chép `files/` và `thumbs/` từ gốc nguồn và từ `accounts/<uid>/`
                let mut file_dirs = vec![src_root.join("files")];
                let mut thumb_dirs = vec![src_root.join("thumbs")];
                let acc_root = src_root.join("accounts");
                if acc_root.is_dir() {
                    if let Ok(rd) = std::fs::read_dir(&acc_root) {
                        for ent in rd.flatten() {
                            file_dirs.push(ent.path().join("files"));
                            thumb_dirs.push(ent.path().join("thumbs"));
                        }
                    }
                }
                for fd in file_dirs {
                    copy_tree_dedup(
                        &fd,
                        &target_files_dir,
                        false,
                        Some(db),
                        now_ms,
                        &cancel,
                        &mut report,
                        &mut on_progress,
                    );
                }
                for td in thumb_dirs {
                    copy_tree_dedup(
                        &td,
                        &target_thumbs_dir,
                        false,
                        None,
                        now_ms,
                        &cancel,
                        &mut report,
                        &mut on_progress,
                    );
                }
            }
            LegacySourceKind::ZaloReceivedFiles | LegacySourceKind::ZaloPcData => {
                let folder_slug = src_root
                    .file_name()
                    .and_then(|s| s.to_str())
                    .map(sanitize_dir_segment)
                    .filter(|s| !s.is_empty())
                    .unwrap_or_else(|| format!("zalo-{}", idx + 1));
                let dest = target_files_dir.join("zalo-import").join(folder_slug);
                let strict_media_ext = src.kind == LegacySourceKind::ZaloPcData;
                copy_tree_dedup(
                    src_root,
                    &dest,
                    strict_media_ext,
                    Some(db),
                    now_ms,
                    &cancel,
                    &mut report,
                    &mut on_progress,
                );
            }
        }
    }

    if report.messages_imported > 0 || report.conversations_imported > 0 {
        db.set_setting("initial_sync_done", "1");
    }

    Ok(report)
}

fn sanitize_dir_segment(raw: &str) -> String {
    raw.chars()
        .map(|c| {
            if c.is_alphanumeric() || c == '-' || c == '_' || c == ' ' {
                c
            } else {
                '_'
            }
        })
        .collect::<String>()
        .trim()
        .to_string()
}

#[allow(clippy::too_many_arguments)]
fn copy_tree_dedup<F>(
    src_root: &Path,
    dst_root: &Path,
    strict_media_ext: bool,
    db: Option<&Db>,
    now_ms: i64,
    cancel: &Arc<AtomicBool>,
    report: &mut ImportReport,
    on_progress: &mut F,
) where
    F: FnMut(ImportProgress),
{
    if !src_root.is_dir() {
        return;
    }
    let mut stack = vec![(src_root.to_path_buf(), 0usize)];
    while let Some((cur, depth)) = stack.pop() {
        if cancel.load(Ordering::Relaxed) {
            return;
        }
        let Ok(rd) = std::fs::read_dir(&cur) else {
            continue;
        };
        for ent in rd.flatten() {
            if cancel.load(Ordering::Relaxed) {
                return;
            }
            let p = ent.path();
            let Ok(ft) = ent.file_type() else {
                continue;
            };
            if ft.is_symlink() {
                continue;
            }
            if ft.is_dir() {
                if depth < 6 {
                    let name = ent.file_name().to_string_lossy().to_ascii_lowercase();
                    if !SKIP_DIR_NAMES.contains(&name.as_str()) {
                        stack.push((p, depth + 1));
                    }
                }
                continue;
            }
            if !ft.is_file() {
                continue;
            }
            if strict_media_ext && !is_importable_media_file(&p) {
                continue;
            }
            let fname = ent.file_name().to_string_lossy().to_string();
            let fname_lower = fname.to_ascii_lowercase();
            if fname_lower == "desktop.ini"
                || fname_lower == "thumbs.db"
                || fname_lower.ends_with(".tmp")
                || fname_lower.ends_with("-wal")
                || fname_lower.ends_with("-shm")
            {
                continue;
            }
            let src_len = ent.metadata().map(|m| m.len()).unwrap_or(0);
            if src_len == 0 {
                continue;
            }

            let Ok(rel) = p.strip_prefix(src_root) else {
                continue;
            };
            let dst_path = dst_root.join(rel);
            if let Some(parent) = dst_path.parent() {
                let _ = std::fs::create_dir_all(parent);
            }

            // Chống trùng: nếu tệp đích đã tồn tại cùng kích thước -> bỏ qua
            if let Ok(dst_meta) = std::fs::metadata(&dst_path) {
                if dst_meta.len() == src_len {
                    report.files_skipped += 1;
                    continue;
                }
            }

            let final_dst = if dst_path.exists() {
                unique_dest_path(&dst_path)
            } else {
                dst_path
            };

            match std::fs::copy(&p, &final_dst) {
                Ok(copied) => {
                    report.files_copied += 1;
                    report.bytes_copied += copied;
                    if let Some(db) = db {
                        let key = format!("legacy:{}", norm_path_key(&final_dst));
                        db.upsert_local_file(&LocalFileRow {
                            file_key: key,
                            thread_id: "legacy_import".to_string(),
                            msg_id: String::new(),
                            kind: classify_file_kind(&final_dst).to_string(),
                            file_name: fname.clone(),
                            local_path: final_dst.to_string_lossy().to_string(),
                            size_bytes: copied,
                            downloaded_at: now_ms,
                            last_accessed_at: now_ms,
                        });
                    }
                    if report.files_copied % 20 == 0 {
                        on_progress(ImportProgress {
                            current_item: fname,
                            files_copied: report.files_copied,
                            messages_imported: report.messages_imported,
                        });
                    }
                }
                Err(e) => {
                    if report.warnings.len() < 12 {
                        report
                            .warnings
                            .push(format!("Không sao chép được {}: {e}", p.display()));
                    }
                }
            }
        }
    }
}

fn unique_dest_path(path: &Path) -> PathBuf {
    let stem = path
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("file");
    let ext = path.extension().and_then(|s| s.to_str());
    let parent = path.parent().unwrap_or_else(|| Path::new("."));
    for i in 1..10_000 {
        let candidate = match ext {
            Some(e) => parent.join(format!("{stem}_{i}.{e}")),
            None => parent.join(format!("{stem}_{i}")),
        };
        if !candidate.exists() {
            return candidate;
        }
    }
    path.to_path_buf()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_test_dir(tag: &str) -> PathBuf {
        let stamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let dir = std::env::temp_dir().join(format!(
            "dpchat_legacy_import_{tag}_{}_{stamp}",
            std::process::id()
        ));
        let _ = std::fs::create_dir_all(&dir);
        dir
    }

    #[test]
    fn detect_and_import_dpchat_and_zalo_received_files_idempotently() {
        let root = temp_test_dir("roundtrip");
        let old_dpchat = root.join("OldDPChat");
        let old_received = root.join("Zalo Received Files");
        let dst_data = root.join("CurrentDPChatData");

        // 1. Tạo dữ liệu DPChat cũ với 1 DB và 1 ảnh
        let old_db = Db::open(&old_dpchat).expect("open old db");
        old_db.cache_message("t100", "in", "u1", "Xin chào từ bản cũ", 1700000001000, None, None, "webchat", "");
        old_db.cache_message("t100", "out", "me", "Đã nhận nhé", 1700000002000, None, None, "webchat", "");
        old_db.remember_user("u1", "Nguyễn Văn A");
        drop(old_db);

        std::fs::create_dir_all(old_dpchat.join("files")).unwrap();
        std::fs::write(old_dpchat.join("files").join("doc1.pdf"), b"PDF_DATA_123").unwrap();

        // 2. Tạo dữ liệu Zalo Received Files cũ
        std::fs::create_dir_all(&old_received).unwrap();
        std::fs::write(old_received.join("photo_old.jpg"), b"JPEG_BYTES_456").unwrap();

        // Kiểm tra nhận diện loại nguồn
        let src_dp = inspect_manual_folder(&old_dpchat).expect("detect DPChatData");
        assert_eq!(src_dp.kind, LegacySourceKind::DpChatData);
        assert_eq!(src_dp.db_files.len(), 1);
        assert_eq!(src_dp.media_file_count, 1);

        let src_rec = inspect_manual_folder(&old_received).expect("detect ZaloReceivedFiles");
        assert_eq!(src_rec.kind, LegacySourceKind::ZaloReceivedFiles);
        assert_eq!(src_rec.media_file_count, 1);

        // 3. Nhập lần 1 vào DB hiện tại
        let cur_db = Db::open(&dst_data).expect("open current db");
        let cancel = Arc::new(AtomicBool::new(false));
        let sources = vec![src_dp.clone(), src_rec.clone()];
        let r1 = import_legacy_sources(&sources, "", &dst_data, &cur_db, cancel.clone(), |_| {})
            .expect("import 1");
        assert_eq!(r1.messages_imported, 2);
        assert_eq!(r1.contacts_imported, 1);
        assert_eq!(r1.files_copied, 2);
        assert_eq!(r1.files_skipped, 0);

        // Đảm bảo tệp gốc KHÔNG bị xoá
        assert!(old_received.join("photo_old.jpg").is_file());
        assert!(old_dpchat.join("files").join("doc1.pdf").is_file());

        // 4. Nhập lần 2 phải chống trùng lặp hoàn toàn
        let r2 = import_legacy_sources(&sources, "", &dst_data, &cur_db, cancel, |_| {})
            .expect("import 2");
        assert_eq!(r2.messages_imported, 0);
        assert_eq!(r2.contacts_imported, 0);
        assert_eq!(r2.files_copied, 0);
        assert_eq!(r2.files_skipped, 2);

        let _ = std::fs::remove_dir_all(&root);
    }
}
