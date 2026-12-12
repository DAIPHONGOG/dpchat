//! Nén một thư mục thành tệp `.zip` để gửi qua Zalo như một tệp thường.
//!
//! Zalo PC gửi thư mục dưới dạng một mục duy nhất; giao thức gốc chưa được xác minh nên Zalux nén
//! thư mục (giữ nguyên cây thư mục bên trong, bọc trong thư mục gốc cùng tên) rồi gửi `Tên.zip`.
//! Mọi người nhận đều mở được mà không phụ thuộc giao thức riêng.
//!
//! Hàm này chạy khối (blocking): luôn gọi từ `spawn_blocking`, không bao giờ trên luồng UI.

use std::fs::{self, File};
use std::io::{self, BufWriter};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use zip::write::SimpleFileOptions;
use zip::{CompressionMethod, ZipWriter};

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
            Self::Io(e) => write!(f, "Không nén được thư mục: {e}"),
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

/// Tên tệp zip an toàn từ tên thư mục (bỏ ký tự cấm trên Windows/Linux).
fn zip_file_name(folder_name: &str) -> String {
    let cleaned: String = folder_name
        .chars()
        .map(|c| match c {
            '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|' => '_',
            c if c.is_control() => '_',
            c => c,
        })
        .collect();
    let trimmed = cleaned.trim().trim_matches('.');
    if trimmed.is_empty() {
        "thu-muc.zip".to_string()
    } else {
        format!("{trimmed}.zip")
    }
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
            let name = format!("{prefix}/{}", child.file_name().to_string_lossy());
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

/// Nén `src` thành `<out_dir>/<TênThưMục>.zip` và trả đường dẫn tệp zip.
pub fn zip_folder(src: &Path, out_dir: &Path) -> Result<PathBuf, FolderZipError> {
    zip_folder_with_limits(src, out_dir, MAX_SOURCE_BYTES, MAX_ENTRIES)
}

pub fn zip_folder_with_limits(
    src: &Path,
    out_dir: &Path,
    max_bytes: u64,
    max_entries: usize,
) -> Result<PathBuf, FolderZipError> {
    if !src.is_dir() {
        return Err(FolderZipError::NotADirectory);
    }
    let folder_name = src
        .file_name()
        .map(|n| n.to_string_lossy().to_string())
        .unwrap_or_else(|| "thu-muc".to_string());
    let entries = collect_entries(src, &folder_name, max_bytes, max_entries)?;
    if !entries.iter().any(|e| !e.is_dir) {
        return Err(FolderZipError::Empty);
    }

    fs::create_dir_all(out_dir)?;
    let zip_path = out_dir.join(zip_file_name(&folder_name));
    let result = write_zip(&zip_path, &folder_name, &entries);
    if result.is_err() {
        let _ = fs::remove_file(&zip_path);
    }
    result.map(|()| zip_path)
}

fn write_zip(zip_path: &Path, root_name: &str, entries: &[Entry]) -> Result<(), FolderZipError> {
    let file = File::create(zip_path)?;
    let mut zip = ZipWriter::new(BufWriter::new(file));
    let deflated = SimpleFileOptions::default()
        .compression_method(CompressionMethod::Deflated)
        .unix_permissions(0o644);
    let stored = SimpleFileOptions::default()
        .compression_method(CompressionMethod::Stored)
        .unix_permissions(0o644);
    zip.add_directory(format!("{root_name}/"), stored.unix_permissions(0o755))?;
    for e in entries {
        if e.is_dir {
            zip.add_directory(format!("{}/", e.name), stored.unix_permissions(0o755))?;
        } else {
            let opts = if is_already_compressed(&e.path) || e.size == 0 {
                stored
            } else {
                deflated
            };
            zip.start_file(&e.name, opts)?;
            let mut f = File::open(&e.path)?;
            io::copy(&mut f, &mut zip)?;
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
            "zalux-folderzip-{name}-{}-{}",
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
        write(&src.join("a.txt"), b"hello zalux");
        write(&src.join("sub/b.txt"), "xin chào".as_bytes());
        write(&src.join("img.png"), &[0u8; 64]);
        fs::create_dir_all(src.join("rong")).unwrap();

        let out = zip_folder(&src, &base.join("out")).unwrap();
        assert_eq!(out.file_name().unwrap(), "Báo cáo.zip");

        let mut ar = zip::ZipArchive::new(File::open(&out).unwrap()).unwrap();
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
        let ar = zip::ZipArchive::new(File::open(out).unwrap()).unwrap();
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
}
