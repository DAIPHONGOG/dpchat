//! Nén và giải nén thư mục `.zip` theo chuẩn gửi thư mục Zalo PC (`fType = 2`,
//! `fdata = {"type":1,"cntImg":...,"total":...,"ver":2,"suffix":"[ZaloPC_Folder]"}`).
//!
//! Mọi hàm nén/giải nén đều chạy khối (blocking): luôn gọi từ `spawn_blocking`, không bao giờ trên luồng UI.

use std::fs::{self, File};
use std::io::{self, BufWriter, Read};
use std::path::{Component, Path, PathBuf};
use std::time::{Duration, SystemTime};

use zip::write::SimpleFileOptions;
use zip::{CompressionMethod, ZipArchive, ZipWriter};

/// Kết quả nén thư mục để gửi qua Zalo (kèm số tệp & số ảnh cho `fdata`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ZippedFolder {
    pub zip_path: PathBuf,
    pub total_files: usize,
    pub image_count: usize,
}

/// Giới hạn tổng dung lượng nguồn (Zalo giới hạn 1 GB mỗi tệp).
pub const MAX_SOURCE_BYTES: u64 = 1024 * 1024 * 1024;
/// Giới hạn số mục (tệp + thư mục con) để tránh nén cây thư mục khổng lồ (`node_modules`, `.git`…).
pub const MAX_ENTRIES: usize = 20_000;

#[derive(Debug, PartialEq, Eq)]
pub enum FolderZipError {
    NotADirectory,
    Empty,
    TooLarge(u64),
    TooManyEntries(usize),
    Io(String),
}

impl std::fmt::Display for FolderZipError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::NotADirectory => write!(f, "Đường dẫn không phải thư mục"),
            Self::Empty => write!(f, "Thư mục trống, không có gì để gửi"),
            Self::TooLarge(n) => write!(
                f,
                "Thư mục quá lớn ({} MB), tối đa {} MB",
                n / (1024 * 1024),
                MAX_SOURCE_BYTES / (1024 * 1024)
            ),
            Self::TooManyEntries(n) => {
                write!(f, "Thư mục có quá nhiều mục ({n}), tối đa {MAX_ENTRIES}")
            }
            Self::Io(e) => write!(f, "Lỗi xử lý thư mục nén: {e}"),
        }
    }
}

impl From<io::Error> for FolderZipError {
    fn from(e: io::Error) -> Self {
        Self::Io(e.to_string())
    }
}

impl From<zip::result::ZipError> for FolderZipError {
    fn from(e: zip::result::ZipError) -> Self {
        Self::Io(e.to_string())
    }
}

#[derive(Debug)]
struct Entry {
    /// Đường dẫn tuyệt đối trên đĩa.
    path: PathBuf,
    /// Đường dẫn bên trong zip (luôn dùng `/`, đã bọc thư mục gốc).
    name: String,
    is_dir: bool,
    size: u64,
}

/// Kiểm tra tên thiết bị đặc biệt bị cấm trên Windows (`CON`, `PRN`, `AUX`, `NUL`, `COM1-9`, `LPT1-9`).
fn is_windows_reserved_name(name: &str) -> bool {
    let stem = name.split('.').next().unwrap_or(name);
    let upper = stem.to_ascii_uppercase();
    matches!(
        upper.as_str(),
        "CON" | "PRN" | "AUX" | "NUL"
            | "COM1" | "COM2" | "COM3" | "COM4" | "COM5" | "COM6" | "COM7" | "COM8" | "COM9"
            | "LPT1" | "LPT2" | "LPT3" | "LPT4" | "LPT5" | "LPT6" | "LPT7" | "LPT8" | "LPT9"
    )
}

/// Làm sạch 1 đoạn tên tệp/thư mục an toàn trên Windows/Linux/macOS (giới hạn <= 120 ký tự).
fn sanitize_path_segment(raw: &str, fallback: &str) -> String {
    let cleaned: String = raw
        .chars()
        .map(|c| match c {
            '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|' => '_',
            c if c.is_control() => '_',
            c => c,
        })
        .collect();
    let trimmed = cleaned.trim_matches(|c: char| c.is_whitespace() || c == '.');
    let capped: String = trimmed.chars().take(120).collect();
    let capped = capped.trim_matches(|c: char| c.is_whitespace() || c == '.');
    if capped.is_empty() {
        fallback.to_string()
    } else if is_windows_reserved_name(capped) {
        format!("_{capped}")
    } else {
        capped.to_string()
    }
}

/// Tên tệp zip an toàn từ tên thư mục (bỏ ký tự cấm trên Windows/Linux).
fn zip_file_name(folder_name: &str) -> String {
    format!("{}.zip", sanitize_path_segment(folder_name, "thu-muc"))
}

/// Duyệt cây thư mục (bỏ qua liên kết mềm để không lặp vô hạn hay rò tệp ngoài thư mục).
fn collect_entries(
    root: &Path,
    root_name: &str,
    max_bytes: u64,
    max_entries: usize,
) -> Result<Vec<Entry>, FolderZipError> {
    let mut out: Vec<Entry> = Vec::new();
    let mut total: u64 = 0;
    let mut stack: Vec<(PathBuf, String)> = vec![(root.to_path_buf(), root_name.to_string())];
    while let Some((dir, prefix)) = stack.pop() {
        let mut children: Vec<_> = fs::read_dir(&dir)?.collect::<Result<_, _>>()?;
        children.sort_by_key(|c| c.file_name());
        for child in children {
            let path = child.path();
            let meta = fs::symlink_metadata(&path)?;
            if meta.file_type().is_symlink() {
                continue;
            }
            let seg = sanitize_path_segment(&child.file_name().to_string_lossy(), "muc");
            let name = format!("{prefix}/{seg}");
            if meta.is_dir() {
                out.push(Entry {
                    path: path.clone(),
                    name: name.clone(),
                    is_dir: true,
                    size: 0,
                });
                stack.push((path, name));
            } else if meta.is_file() {
                total = total.saturating_add(meta.len());
                if total > max_bytes {
                    return Err(FolderZipError::TooLarge(total));
                }
                out.push(Entry {
                    path,
                    name,
                    is_dir: false,
                    size: meta.len(),
                });
            }
            if out.len() > max_entries {
                return Err(FolderZipError::TooManyEntries(out.len()));
            }
        }
    }
    Ok(out)
}

/// Các định dạng đã nén sẵn: lưu nguyên (`Stored`) để tiết kiệm CPU.
fn is_already_compressed(path: &Path) -> bool {
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .map(str::to_ascii_lowercase)
        .unwrap_or_default();
    matches!(
        ext.as_str(),
        "jpg" | "jpeg" | "png" | "gif" | "webp" | "heic" | "mp4" | "mov" | "mkv" | "webm"
            | "mp3" | "aac" | "m4a" | "ogg" | "zip" | "7z" | "rar" | "gz" | "xz" | "bz2"
            | "pdf" | "docx" | "xlsx" | "pptx"
    )
}

/// Các định dạng ảnh để đếm `cntImg` trong `fdata` chuẩn Zalo PC.
fn is_image_file(path: &Path) -> bool {
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .map(str::to_ascii_lowercase)
        .unwrap_or_default();
    matches!(
        ext.as_str(),
        "jpg" | "jpeg" | "png" | "gif" | "webp" | "bmp" | "heic" | "heif" | "avif"
    )
}

/// Tên thư mục an toàn trên Windows/Linux (bỏ đuôi `.zip` không phân biệt hoa/thường và ký tự cấm).
pub fn safe_folder_display_name(raw: &str) -> String {
    let trimmed_in = raw.trim();
    let stripped = if trimmed_in.len() >= 4
        && trimmed_in[trimmed_in.len() - 4..].eq_ignore_ascii_case(".zip")
    {
        &trimmed_in[..trimmed_in.len() - 4]
    } else {
        trimmed_in
    };
    sanitize_path_segment(stripped, "thu-muc")
}

/// Nén `src` thành `<out_dir>/<TênThưMục>.zip` và trả về đường dẫn zip + thống kê tệp/ảnh.
pub fn zip_folder(src: &Path, out_dir: &Path) -> Result<ZippedFolder, FolderZipError> {
    zip_folder_with_limits(src, out_dir, MAX_SOURCE_BYTES, MAX_ENTRIES)
}

pub fn zip_folder_with_limits(
    src: &Path,
    out_dir: &Path,
    max_bytes: u64,
    max_entries: usize,
) -> Result<ZippedFolder, FolderZipError> {
    if !src.is_dir() {
        return Err(FolderZipError::NotADirectory);
    }
    let raw_folder_name = src
        .file_name()
        .map(|n| n.to_string_lossy().to_string())
        .unwrap_or_else(|| "thu-muc".to_string());
    let root_name = sanitize_path_segment(&raw_folder_name, "thu-muc");
    let entries = collect_entries(src, &root_name, max_bytes, max_entries)?;
    let total_files = entries.iter().filter(|e| !e.is_dir).count();
    if total_files == 0 {
        return Err(FolderZipError::Empty);
    }
    let image_count = entries
        .iter()
        .filter(|e| !e.is_dir && is_image_file(&e.path))
        .count();

    fs::create_dir_all(out_dir)?;
    let zip_path = out_dir.join(zip_file_name(&root_name));
    let result = write_zip(&zip_path, &root_name, &entries, max_bytes);
    if result.is_err() {
        let _ = fs::remove_file(&zip_path);
    }
    result.map(|()| ZippedFolder {
        zip_path,
        total_files,
        image_count,
    })
}

/// Tạo nguyên tử thư mục đích chưa tồn tại trong `target_root` (`name`, `name (2)`, `name (3)`…),
/// tránh race khi hai lượt tải thư mục cùng tên giải nén song song hoặc gặp symlink gãy.
fn create_unique_dir(target_root: &Path, base_name: &str) -> io::Result<PathBuf> {
    let first = target_root.join(base_name);
    match fs::create_dir(&first) {
        Ok(()) => return Ok(first),
        Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {}
        Err(e) => return Err(e),
    }
    for i in 2..=9999u32 {
        let cand = target_root.join(format!("{base_name} ({i})"));
        match fs::create_dir(&cand) {
            Ok(()) => return Ok(cand),
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(e),
        }
    }
    let fallback = target_root.join(format!(
        "{base_name}-{}-{}",
        std::process::id(),
        SystemTime::now()
            .duration_since(SystemTime::UNIX_EPOCH)
            .map(|d| d.as_millis())
            .unwrap_or(0)
    ));
    fs::create_dir(&fallback)?;
    Ok(fallback)
}

/// Giải nén tệp `.zip` của tin nhắn thư mục vào `<target_root>/<folder_name>` (tránh lồng đôi
/// `folder/folder/` và chặn tuyệt đối zip-slip / zip bomb).
pub fn extract_folder_zip(
    zip_path: &Path,
    target_root: &Path,
    folder_name_hint: &str,
) -> Result<PathBuf, FolderZipError> {
    extract_folder_zip_with_limits(
        zip_path,
        target_root,
        folder_name_hint,
        MAX_SOURCE_BYTES,
        MAX_ENTRIES,
    )
}

pub fn extract_folder_zip_with_limits(
    zip_path: &Path,
    target_root: &Path,
    folder_name_hint: &str,
    max_bytes: u64,
    max_entries: usize,
) -> Result<PathBuf, FolderZipError> {
    let file = File::open(zip_path)?;
    let mut ar = ZipArchive::new(file)?;
    if ar.len() > max_entries {
        return Err(FolderZipError::TooManyEntries(ar.len()));
    }

    // Kiểm tra trước mọi mục có cùng 1 thư mục gốc bọc ngoài không (để không tạo `plan/plan/...`),
    // đồng thời chặn sớm zip-bomb khai báo kích thước vượt `max_bytes`.
    let mut common_root: Option<String> = None;
    let mut all_under_single_root = true;
    let mut valid_count = 0usize;
    let mut declared_total: u64 = 0;
    for i in 0..ar.len() {
        let entry = ar.by_index(i)?;
        if entry.is_symlink() {
            continue;
        }
        let Some(rel) = entry.enclosed_name() else {
            return Err(FolderZipError::Io(
                "tệp nén chứa đường dẫn không hợp lệ".to_string(),
            ));
        };
        if !entry.is_dir() {
            declared_total = declared_total.saturating_add(entry.size());
            if declared_total > max_bytes {
                return Err(FolderZipError::TooLarge(declared_total));
            }
        }
        let mut comps = rel.components();
        let Some(Component::Normal(first)) = comps.next() else {
            continue;
        };
        valid_count += 1;
        let has_more = comps.next().is_some();
        let first_str = first.to_string_lossy().to_string();
        if !entry.is_dir() && !has_more {
            // Có tệp nằm thẳng ở gốc zip -> không bọc chung trong 1 thư mục.
            all_under_single_root = false;
        } else {
            match &common_root {
                None => common_root = Some(first_str),
                Some(prev) if prev != &first_str => all_under_single_root = false,
                _ => {}
            }
        }
    }
    if valid_count == 0 {
        return Err(FolderZipError::Empty);
    }

    let base_name = safe_folder_display_name(folder_name_hint);
    fs::create_dir_all(target_root)?;
    let dest_root = create_unique_dir(target_root, &base_name)?;

    let strip_prefix = if all_under_single_root {
        common_root
    } else {
        None
    };

    let mut total_written: u64 = 0;
    let extract_res: Result<(), FolderZipError> = (|| {
        for i in 0..ar.len() {
            let mut entry = ar.by_index(i)?;
            if entry.is_symlink() {
                continue;
            }
            let Some(rel) = entry.enclosed_name() else {
                return Err(FolderZipError::Io(
                    "tệp nén chứa đường dẫn không hợp lệ".to_string(),
                ));
            };
            let rel_stripped = if let Some(ref prefix) = strip_prefix {
                match rel.strip_prefix(prefix) {
                    Ok(sub) => sub.to_path_buf(),
                    Err(_) => rel,
                }
            } else {
                rel
            };
            let mut safe_rel = PathBuf::new();
            for comp in rel_stripped.components() {
                if let Component::Normal(seg) = comp {
                    safe_rel.push(sanitize_path_segment(&seg.to_string_lossy(), "muc"));
                }
            }
            if safe_rel.as_os_str().is_empty() {
                continue;
            }
            let out_path = dest_root.join(&safe_rel);
            if entry.is_dir() {
                fs::create_dir_all(&out_path)?;
            } else {
                if let Some(parent) = out_path.parent() {
                    fs::create_dir_all(parent)?;
                }
                let mut out_file = File::create(&out_path)?;
                let mut buf = [0u8; 64 * 1024];
                loop {
                    let n = entry.read(&mut buf)?;
                    if n == 0 {
                        break;
                    }
                    total_written = total_written.saturating_add(n as u64);
                    if total_written > max_bytes {
                        return Err(FolderZipError::TooLarge(total_written));
                    }
                    io::Write::write_all(&mut out_file, &buf[..n])?;
                }
            }
        }
        Ok(())
    })();

    if extract_res.is_err() {
        let _ = fs::remove_dir_all(&dest_root);
    }
    extract_res.map(|()| dest_root)
}

fn write_zip(
    zip_path: &Path,
    root_name: &str,
    entries: &[Entry],
    max_bytes: u64,
) -> Result<(), FolderZipError> {
    let file = File::create(zip_path)?;
    let mut zip = ZipWriter::new(BufWriter::new(file));
    let deflated = SimpleFileOptions::default()
        .compression_method(CompressionMethod::Deflated)
        .unix_permissions(0o644);
    let stored = SimpleFileOptions::default()
        .compression_method(CompressionMethod::Stored)
        .unix_permissions(0o644);
    zip.add_directory(format!("{root_name}/"), stored.unix_permissions(0o755))?;
    let mut total_copied: u64 = 0;
    for e in entries {
        if e.is_dir {
            zip.add_directory(format!("{}/", e.name), stored.unix_permissions(0o755))?;
        } else {
            // Re-check symlink trước khi mở để chống TOCTOU thay file thành symlink
            if fs::symlink_metadata(&e.path)
                .map(|m| m.file_type().is_symlink())
                .unwrap_or(true)
            {
                continue;
            }
            let opts = if is_already_compressed(&e.path) || e.size == 0 {
                stored
            } else {
                deflated
            };
            zip.start_file(&e.name, opts)?;
            let remaining = max_bytes.saturating_sub(total_copied);
            let f = File::open(&e.path)?;
            let mut limited = f.take(remaining.saturating_add(1));
            let copied = io::copy(&mut limited, &mut zip)?;
            total_copied = total_copied.saturating_add(copied);
            if total_copied > max_bytes {
                return Err(FolderZipError::TooLarge(total_copied));
            }
        }
    }
    zip.finish()?.into_inner().map_err(|e| e.into_error())?;
    Ok(())
}

/// Dọn các thư mục tạm `folder-*` đã quá `max_age` trong `root` (zip đã gửi không còn cần).
pub fn cleanup_stale(root: &Path, max_age: Duration) {
    let Ok(rd) = fs::read_dir(root) else {
        return;
    };
    let now = SystemTime::now();
    for ent in rd.flatten() {
        if !ent.file_name().to_string_lossy().starts_with("folder-") {
            continue;
        }
        let old = ent
            .metadata()
            .and_then(|m| m.modified())
            .ok()
            .and_then(|t| now.duration_since(t).ok())
            .is_some_and(|age| age >= max_age);
        if old {
            let _ = fs::remove_dir_all(ent.path());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read, Write};

    fn tmp(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "dpzalo-folderzip-{name}-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(SystemTime::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn write(path: &Path, bytes: &[u8]) {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        File::create(path).unwrap().write_all(bytes).unwrap();
    }

    #[test]
    fn zips_tree_with_root_folder_and_readable_content() {
        let base = tmp("tree");
        let src = base.join("Báo cáo");
        write(&src.join("a.txt"), b"hello dpzalo");
        write(&src.join("sub/b.txt"), "xin chào".as_bytes());
        write(&src.join("img.png"), &[0u8; 64]);
        fs::create_dir_all(src.join("rong")).unwrap();

        let out = zip_folder(&src, &base.join("out")).unwrap();
        assert_eq!(out.zip_path.file_name().unwrap(), "Báo cáo.zip");
        assert_eq!(out.total_files, 3);
        assert_eq!(out.image_count, 1);

        let mut ar = zip::ZipArchive::new(File::open(&out.zip_path).unwrap()).unwrap();
        let names: Vec<String> = (0..ar.len())
            .map(|i| ar.by_index(i).unwrap().name().to_string())
            .collect();
        for expect in [
            "Báo cáo/",
            "Báo cáo/a.txt",
            "Báo cáo/sub/",
            "Báo cáo/sub/b.txt",
            "Báo cáo/img.png",
            "Báo cáo/rong/",
        ] {
            assert!(names.iter().any(|n| n == expect), "thiếu {expect}: {names:?}");
        }
        let mut s = String::new();
        ar.by_name("Báo cáo/sub/b.txt")
            .unwrap()
            .read_to_string(&mut s)
            .unwrap();
        assert_eq!(s, "xin chào");

        // Giải nén không lồng đôi `Báo cáo/Báo cáo/`, và tự đánh số khi trùng tên.
        let dl = base.join("dl");
        let extracted1 = extract_folder_zip(&out.zip_path, &dl, "Báo cáo.zip").unwrap();
        assert_eq!(extracted1, dl.join("Báo cáo"));
        assert_eq!(fs::read_to_string(extracted1.join("sub/b.txt")).unwrap(), "xin chào");
        let extracted2 = extract_folder_zip(&out.zip_path, &dl, "Báo cáo.zip").unwrap();
        assert_eq!(extracted2, dl.join("Báo cáo (2)"));
        assert!(extracted2.join("a.txt").is_file());
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn extract_handles_flat_zip_and_rejects_zip_slip() {
        let base = tmp("extract-flat");
        let flat_zip = base.join("plan.zip");
        {
            let mut z = ZipWriter::new(File::create(&flat_zip).unwrap());
            z.start_file("readme.md", SimpleFileOptions::default()).unwrap();
            z.write_all(b"ok").unwrap();
            z.start_file("sub/item.txt", SimpleFileOptions::default()).unwrap();
            z.write_all(b"nested").unwrap();
            z.finish().unwrap();
        }
        let dl = base.join("dl");
        let extracted = extract_folder_zip(&flat_zip, &dl, "plan.zip").unwrap();
        assert_eq!(extracted, dl.join("plan"));
        assert_eq!(fs::read_to_string(extracted.join("readme.md")).unwrap(), "ok");
        assert_eq!(fs::read_to_string(extracted.join("sub/item.txt")).unwrap(), "nested");

        let evil_zip = base.join("evil.zip");
        {
            let mut z = ZipWriter::new(File::create(&evil_zip).unwrap());
            z.start_file("../escape.txt", SimpleFileOptions::default()).unwrap();
            z.write_all(b"nope").unwrap();
            z.finish().unwrap();
        }
        assert!(extract_folder_zip(&evil_zip, &dl, "evil.zip").is_err());
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn rejects_empty_file_and_oversized_sources() {
        let base = tmp("limits");
        let empty = base.join("trong");
        fs::create_dir_all(&empty).unwrap();
        fs::create_dir_all(empty.join("chi-thu-muc-con")).unwrap();
        assert_eq!(
            zip_folder(&empty, &base.join("o")),
            Err(FolderZipError::Empty)
        );

        let f = base.join("file.txt");
        write(&f, b"x");
        assert_eq!(
            zip_folder(&f, &base.join("o")),
            Err(FolderZipError::NotADirectory)
        );

        let big = base.join("big");
        write(&big.join("a.bin"), &[1u8; 100]);
        write(&big.join("b.bin"), &[1u8; 100]);
        assert!(matches!(
            zip_folder_with_limits(&big, &base.join("o"), 150, 100),
            Err(FolderZipError::TooLarge(_))
        ));
        assert!(matches!(
            zip_folder_with_limits(&big, &base.join("o"), 10_000, 1),
            Err(FolderZipError::TooManyEntries(_))
        ));
        assert!(!base.join("o").join("big.zip").exists());
        let _ = fs::remove_dir_all(&base);
    }

    #[cfg(unix)]
    #[test]
    fn skips_symlinks() {
        let base = tmp("symlink");
        let src = base.join("d");
        write(&src.join("real.txt"), b"ok");
        write(&base.join("secret.txt"), b"nope");
        std::os::unix::fs::symlink(base.join("secret.txt"), src.join("link.txt")).unwrap();
        let out = zip_folder(&src, &base.join("out")).unwrap();
        let ar = zip::ZipArchive::new(File::open(&out.zip_path).unwrap()).unwrap();
        let names: Vec<&str> = ar.file_names().collect();
        assert!(names.contains(&"d/real.txt"));
        assert!(!names.iter().any(|n| n.contains("link.txt")));
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn zip_file_name_strips_forbidden_chars() {
        assert_eq!(zip_file_name("a/b:c"), "a_b_c.zip");
        assert_eq!(zip_file_name("..."), "thu-muc.zip");
        assert_eq!(zip_file_name("Tài liệu"), "Tài liệu.zip");
    }

    #[test]
    fn safe_folder_display_name_sanitizes_dots_reserved_and_length() {
        assert_eq!(safe_folder_display_name(". .. ."), "thu-muc");
        assert_eq!(safe_folder_display_name("foo . .ZIP"), "foo");
        assert_eq!(safe_folder_display_name("CON.zip"), "_CON");
        assert_eq!(safe_folder_display_name("nul.txt"), "_nul.txt");
        let long = "a".repeat(200);
        assert!(safe_folder_display_name(&long).chars().count() <= 120);
    }

    #[test]
    fn extract_rejects_oversized_zip_and_cleans_up() {
        let base = tmp("zip-bomb");
        let zpath = base.join("bomb.zip");
        {
            let mut z = ZipWriter::new(File::create(&zpath).unwrap());
            z.start_file("big.bin", SimpleFileOptions::default()).unwrap();
            z.write_all(&vec![b'A'; 512]).unwrap();
            z.finish().unwrap();
        }
        let dl = base.join("dl");
        let err = extract_folder_zip_with_limits(&zpath, &dl, "bomb.zip", 100, 100);
        assert!(matches!(err, Err(FolderZipError::TooLarge(_))));
        assert!(!dl.join("bomb").exists());
        let _ = fs::remove_dir_all(&base);
    }
}
