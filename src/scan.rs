//! Listing folders on the real disk for the plan. One directory handle per folder and
//! `GetFileInformationByHandleEx(FileIdBothDirectoryInfo)` hand out every entry's size, modified
//! time, attributes and file id in a few calls (the id is what tells a moved file from a new
//! one). File systems without it (some network shares) are listed through `std::fs::read_dir`,
//! without ids. Links, junctions and mount points are never followed; online-only cloud files
//! are not read (reading one downloads it).

use crate::plan::{Item, Kind, Tree};
use std::path::{Path, PathBuf};

/// The `\\?\` form of an absolute path: no 260-character limit, no name rewriting.
/// `C:\x` becomes `\\?\C:\x`, `\\server\share\x` becomes `\\?\UNC\server\share\x`.
pub fn long(p: &Path) -> PathBuf {
    let s = p.as_os_str().to_string_lossy();
    if s.starts_with(r"\\?\") {
        return p.to_path_buf();
    }
    if let Some(rest) = s.strip_prefix(r"\\") {
        return PathBuf::from(format!(r"\\?\UNC\{rest}"));
    }
    PathBuf::from(format!(r"\\?\{s}"))
}

/// `root\rel` in the long form (rel "" is the root itself).
pub fn at(root: &Path, rel: &str) -> PathBuf {
    let base = long(root);
    if rel.is_empty() { base } else { base.join(rel) }
}

/// The holds and the acts through them live in `held`.
pub use crate::held::{Pinned, pin, pin_parents};

const FILE_ATTRIBUTE_DIRECTORY: u32 = 0x10;
const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;
const FILE_ATTRIBUTE_OFFLINE: u32 = 0x1000;
const FILE_ATTRIBUTE_RECALL_ON_OPEN: u32 = 0x4_0000;
const FILE_ATTRIBUTE_RECALL_ON_DATA_ACCESS: u32 = 0x40_0000;
/// Reparse tags with this bit stand for another name (symlinks, junctions, mount points).
const NAME_SURROGATE: u32 = 0x2000_0000;

/// What kind of entry a listing says this is, from its attributes and (for a reparse point) its
/// tag. Name-surrogate reparse points (symlink, junction, mount point) are links; other reparse
/// points (a OneDrive file that is on this PC, deduplicated files) are data.
pub fn kind_of(attrs: u32, tag: u32) -> Kind {
    if attrs & FILE_ATTRIBUTE_REPARSE_POINT != 0 && tag & NAME_SURROGATE != 0 {
        return Kind::Link;
    }
    if attrs & FILE_ATTRIBUTE_DIRECTORY != 0 {
        return Kind::Dir;
    }
    if attrs & (FILE_ATTRIBUTE_RECALL_ON_DATA_ACCESS | FILE_ATTRIBUTE_RECALL_ON_OPEN | FILE_ATTRIBUTE_OFFLINE) != 0 {
        return Kind::Placeholder;
    }
    Kind::File
}

/// One folder tree on disk.
pub struct FsTree {
    root: PathBuf,
}

impl FsTree {
    pub fn new(root: &Path) -> FsTree {
        FsTree { root: root.to_path_buf() }
    }
}

impl Tree for FsTree {
    fn list(&self, rel: &str) -> std::io::Result<Vec<Item>> {
        let dir = at(&self.root, rel);
        match list_with_ids(&dir) {
            Err(e) if matches!(e.raw_os_error(), Some(1 | 50 | 87 | 124)) => list_plain(&dir),
            r => r,
        }
    }
}

/// A listed name as text, and whether it can be used as one name in a path: valid UTF-16, and
/// not something no Windows folder holds (empty, `.`, `..`, a `\`, `/`, `:` or NUL in it: a
/// misbehaving share could hand those out, and joined into a path they would climb or name a
/// stream). False: the entry is `BadName`, never joined into a path.
fn name_of(units: &[u16]) -> (String, bool) {
    match String::from_utf16(units) {
        Ok(s) => {
            let ok = name_ok(&s);
            (s, ok)
        }
        Err(_) => (String::from_utf16_lossy(units), false),
    }
}

pub fn name_ok(s: &str) -> bool {
    !(s.is_empty() || s == "." || s == ".." || s.contains(['\\', '/', ':', '\0']))
}

/// A folder's entries with their file ids, straight from the file system.
pub fn list_with_ids(dir: &Path) -> std::io::Result<Vec<Item>> {
    use windows_sys::Win32::Foundation::INVALID_HANDLE_VALUE;
    use windows_sys::Win32::Storage::FileSystem::{CreateFileW, FILE_FLAG_BACKUP_SEMANTICS, FILE_LIST_DIRECTORY, FILE_SHARE_DELETE, FILE_SHARE_READ, FILE_SHARE_WRITE, OPEN_EXISTING, SYNCHRONIZE};
    let w = crate::host::wide_path(dir);
    let h = unsafe {
        CreateFileW(
            w.as_ptr(),
            FILE_LIST_DIRECTORY | SYNCHRONIZE,
            FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
            std::ptr::null(),
            OPEN_EXISTING,
            FILE_FLAG_BACKUP_SEMANTICS,
            std::ptr::null_mut(),
        )
    };
    if h == INVALID_HANDLE_VALUE {
        return Err(std::io::Error::last_os_error());
    }
    use std::os::windows::io::FromRawHandle;
    // SAFETY: a handle CreateFileW just opened, owned (and closed) by the File from here on.
    let f = unsafe { std::fs::File::from_raw_handle(h as _) };
    list_handle(&f, Some(dir))
}

/// The entries of the folder open as `f` (with FILE_LIST_DIRECTORY, synchronous). `dir`: its
/// path, to ask an entry whose listing has no reparse tag; None (a held folder) takes
/// such an entry for a link.
pub fn list_handle(f: &std::fs::File, dir: Option<&Path>) -> std::io::Result<Vec<Item>> {
    use std::os::windows::io::AsRawHandle;
    let h = f.as_raw_handle() as windows_sys::Win32::Foundation::HANDLE;
    use windows_sys::Win32::Storage::FileSystem::{FileIdBothDirectoryInfo, FileIdBothDirectoryRestartInfo, GetFileInformationByHandleEx};
    // u64s: the records inside are 8-byte aligned.
    let mut buf = vec![0u64; 64 * 1024 / 8];
    let mut out = Vec::new();
    let mut class = FileIdBothDirectoryRestartInfo;
    loop {
        let ok = unsafe { GetFileInformationByHandleEx(h, class, buf.as_mut_ptr().cast(), (buf.len() * 8) as u32) };
        if ok == 0 {
            let e = std::io::Error::last_os_error();
            if end_of_listing(e.raw_os_error(), class == FileIdBothDirectoryRestartInfo) {
                break;
            }
            return Err(e);
        }
        class = FileIdBothDirectoryInfo;
        records(&buf, dir, &mut out)?;
    }
    Ok(out)
}

/// Whether a failed query of a folder is the end of its listing: no more entries
/// (ERROR_NO_MORE_FILES), or none at all on the first query (ERROR_FILE_NOT_FOUND). The root of a
/// FAT or exFAT drive has no `.` and `..`, so an empty one answers its first query that way.
fn end_of_listing(e: Option<i32>, first: bool) -> bool {
    e == Some(18) || (first && e == Some(2))
}

/// One buffer of FileIdBothDirectoryInfo records into `out`. Every record's header and name are
/// checked to lie inside the buffer before they are read, and each next record to start after
/// this one's header: a share that hands out a bad offset or name length is ERROR_INVALID_DATA
/// for the folder, never a read outside the buffer.
fn records(buf: &[u64], dir: Option<&Path>, out: &mut Vec<Item>) -> std::io::Result<()> {
    use windows_sys::Win32::Storage::FileSystem::FILE_ID_BOTH_DIR_INFO;
    let bad = || std::io::Error::from_raw_os_error(13); // ERROR_INVALID_DATA
    let size = buf.len() * 8;
    let whole = std::mem::size_of::<FILE_ID_BOTH_DIR_INFO>();
    let header = std::mem::offset_of!(FILE_ID_BOTH_DIR_INFO, FileName);
    let base = buf.as_ptr() as *const u8;
    let mut off = 0usize;
    loop {
        if off.checked_add(whole).is_none_or(|end| end > size) {
            return Err(bad());
        }
        // SAFETY: the whole record header lies inside `buf` (checked above); read unaligned-safe.
        let rec = unsafe { std::ptr::read_unaligned(base.add(off) as *const FILE_ID_BOTH_DIR_INFO) };
        let name_bytes = rec.FileNameLength as usize;
        let next = rec.NextEntryOffset as usize;
        if off + header + name_bytes > size || (next != 0 && next < header + name_bytes) {
            return Err(bad());
        }
        let name_ptr = unsafe { base.add(off + header) as *const u16 };
        // SAFETY: the name lies inside `buf` (checked above).
        let units: Vec<u16> = (0..name_bytes / 2).map(|i| unsafe { std::ptr::read_unaligned(name_ptr.add(i)) }).collect();
        let skip = units == [b'.' as u16] || units == [b'.' as u16, b'.' as u16];
        if !skip {
            let (name, valid) = name_of(&units);
            let attrs = rec.FileAttributes;
            let mut kind = kind_of(attrs, rec.EaSize);
            if valid && attrs & FILE_ATTRIBUTE_REPARSE_POINT != 0 && rec.EaSize == 0 {
                // No tag in the listing: ask the entry itself (std reads the tag).
                if dir.is_none_or(|dir| std::fs::symlink_metadata(dir.join(&name)).map(|m| m.file_type().is_symlink()).unwrap_or(true)) {
                    kind = Kind::Link;
                }
            }
            if !valid {
                kind = Kind::BadName;
            }
            let bytes = if kind == Kind::Dir { 0 } else { rec.EndOfFile.max(0) as u64 };
            out.push(Item { name, kind, size: bytes, mtime: rec.LastWriteTime.max(0) as u64, id: rec.FileId.max(0) as u64 });
        }
        if next == 0 {
            return Ok(());
        }
        off += next;
    }
}

/// A folder's entries the portable way (no file ids).
pub fn list_plain(dir: &Path) -> std::io::Result<Vec<Item>> {
    use std::os::windows::fs::MetadataExt;
    let mut out = Vec::new();
    for e in std::fs::read_dir(dir)? {
        let e = e?;
        let name = e.file_name();
        let Some(name) = name.to_str().filter(|n| name_ok(n)).map(str::to_string) else {
            out.push(Item { name: name.to_string_lossy().into_owned(), kind: Kind::BadName, size: 0, mtime: 0, id: 0 });
            continue;
        };
        let (ft, md) = match (e.file_type(), e.metadata()) {
            (Ok(ft), Ok(md)) => (ft, md),
            // Gone between the listing and now: as if never listed.
            _ => continue,
        };
        let kind = if ft.is_symlink() { Kind::Link } else { kind_of(md.file_attributes() & !FILE_ATTRIBUTE_REPARSE_POINT, 0) };
        let size = if kind == Kind::Dir { 0 } else { md.file_size() };
        out.push(Item { name, kind, size, mtime: md.last_write_time(), id: 0 });
    }
    Ok(out)
}

/// The drive or share that `path` lives on (`D:\Sync` asks about `D:\`, `\\nas\share\x` about
/// `\\nas\share`).
pub fn root_of(path: &Path) -> PathBuf {
    let s = path.to_string_lossy();
    if let Some(rest) = s.strip_prefix(r"\\") {
        let mut parts = rest.split('\\').filter(|p| !p.is_empty());
        if let (Some(server), Some(share)) = (parts.next(), parts.next()) {
            return PathBuf::from(format!(r"\\{server}\{share}\"));
        }
        return path.to_path_buf();
    }
    path.ancestors().last().map(Path::to_path_buf).unwrap_or_else(|| path.to_path_buf())
}

pub fn reachable(path: &Path) -> bool {
    std::fs::metadata(long(&root_of(path))).map(|m| m.is_dir()).unwrap_or(false)
}

pub fn is_dir(path: &Path) -> bool {
    std::fs::metadata(long(path)).map(|m| m.is_dir()).unwrap_or(false)
}

/// A folder path as the app keeps it: absolute, backslashes, no trailing separator (except a
/// drive root, `D:\`), `..` and `.` resolved.
pub fn normalize(input: &str) -> Result<PathBuf, String> {
    let t = input.trim().trim_matches('"').replace('/', "\\");
    if t.is_empty() {
        return Err("Choose a folder.".into());
    }
    let b = t.as_bytes();
    let drive = b.len() >= 2 && b[0].is_ascii_alphabetic() && b[1] == b':';
    let unc = t.starts_with(r"\\") && t[2..].split('\\').filter(|p| !p.is_empty()).count() >= 2;
    if !(drive && (b.len() == 2 || b[2] == b'\\')) && !unc {
        return Err(format!("\"{t}\" is not a full folder path (like D:\\Photos or \\\\server\\share\\folder)."));
    }
    if t.starts_with(r"\\?\") || t.starts_with(r"\\.\") {
        return Err("Type the folder without the \\\\?\\ prefix.".into());
    }
    let abs = std::path::absolute(if drive && b.len() == 2 { format!("{t}\\") } else { t.clone() }).map_err(|e| e.to_string())?;
    let mut s = abs.to_string_lossy().to_string();
    while s.len() > 3 && s.ends_with('\\') {
        s.pop();
    }
    if drive {
        s = s[..1].to_ascii_uppercase() + &s[1..];
    }
    Ok(PathBuf::from(s))
}
