//! Bytes on the disk: one file copied with `CopyFileExW` onto a temp file the sync holds
//! (attributes and times carried, progress reported, cancellable mid-file), a file's size, time
//! and identity, and the content compare. Renames, moves, deletes and time stamps go through the
//! held folders (`held`), never by path from here. Every path here is already in the `\\?\` form
//! (see `scan::long`).

use std::io;
use std::path::Path;
use std::sync::atomic::{AtomicI32, Ordering};

fn wide(p: &Path) -> Vec<u16> {
    crate::host::wide_path(p)
}

pub const ERROR_SHARING_VIOLATION: i32 = 32;
pub const ERROR_LOCK_VIOLATION: i32 = 33;
pub const ERROR_HANDLE_DISK_FULL: i32 = 39;
pub const ERROR_DISK_FULL: i32 = 112;
pub const ERROR_FILE_TOO_LARGE: i32 = 223;
pub const ERROR_REQUEST_ABORTED: i32 = 1235;

/// A reason people can read, without the "(os error 32)".
pub fn describe(e: &io::Error) -> String {
    let code = e.raw_os_error().unwrap_or(-1);
    let s = match code {
        2 => "Not found",
        3 => "The folder is not there",
        5 => "Access denied",
        ERROR_SHARING_VIOLATION | ERROR_LOCK_VIOLATION => "In use by another program",
        ERROR_HANDLE_DISK_FULL | ERROR_DISK_FULL => "The disk is full",
        15 | 21 | 53 | 55 | 64 | 67 | 1167 => "The drive or network share went away",
        80 | 183 => "Something of that name is already there",
        206 => "The name is too long for the destination",
        123 => "The destination does not accept this name",
        ERROR_FILE_TOO_LARGE => "Too large for the drive it goes to (a FAT32 drive holds files of up to 4 GB)",
        1920 => "The file cannot be accessed by the system",
        ERROR_REQUEST_ABORTED => "Cancelled",
        _ => "",
    };
    if !s.is_empty() {
        return s.to_string();
    }
    let t = e.to_string();
    match t.find(" (os error") {
        Some(i) => t[..i].trim_end_matches('.').to_string(),
        None => t,
    }
}

pub fn is_locked(e: &io::Error) -> bool {
    matches!(e.raw_os_error(), Some(ERROR_SHARING_VIOLATION | ERROR_LOCK_VIOLATION))
}

pub fn is_disk_full(e: &io::Error) -> bool {
    matches!(e.raw_os_error(), Some(ERROR_DISK_FULL | ERROR_HANDLE_DISK_FULL))
}

pub fn is_cancelled(e: &io::Error) -> bool {
    e.raw_os_error() == Some(ERROR_REQUEST_ABORTED)
}

/// The most one file can hold on a FAT32 drive: 4 GB less one byte.
pub const FAT32_FILE_MAX: u64 = u32::MAX as u64;

/// A failed copy's "disk full" told from "this file is too big for that drive". Windows answers
/// disk full when a file of 4 GB or more goes to a FAT32 drive (many USB sticks), however much
/// room the drive has: freeing space never helps, and every later file would still fit. So a file
/// past FAT32's limit (`size`) that failed as disk full on a drive with room for all of it
/// (`free`: its free bytes once the copy's temp file is gone) fails as too large instead, and
/// the sync goes on. Unknown free space, a smaller file or any other error stay as they are.
pub fn full_or_too_big(e: io::Error, size: u64, free: Option<u64>) -> io::Error {
    if is_disk_full(&e) && size > FAT32_FILE_MAX && free.is_some_and(|f| f >= size) { io::Error::from_raw_os_error(ERROR_FILE_TOO_LARGE) } else { e }
}

/// The bytes free for this user on the drive a folder is on; None when Windows does not say.
pub fn free_space(dir: &Path) -> Option<u64> {
    use windows_sys::Win32::Storage::FileSystem::GetDiskFreeSpaceExW;
    // The folder with its separator, as GetDiskFreeSpaceExW takes a share's.
    let mut w = wide(dir);
    w.pop();
    if w.last() != Some(&u16::from(b'\\')) {
        w.push(u16::from(b'\\'));
    }
    w.push(0);
    let mut free = 0u64;
    // SAFETY: a NUL-ended path and an out-pointer; the other counts are not asked for.
    (unsafe { GetDiskFreeSpaceExW(w.as_ptr(), &mut free, std::ptr::null_mut(), std::ptr::null_mut()) } != 0).then_some(free)
}

struct Ctx<'a> {
    cancel: &'a AtomicI32,
    progress: &'a dyn Fn(u64),
}

unsafe extern "system" fn on_progress(
    _total: i64,
    done: i64,
    _stream_size: i64,
    _stream_done: i64,
    _stream: u32,
    _reason: u32,
    _src: windows_sys::Win32::Foundation::HANDLE,
    _dst: windows_sys::Win32::Foundation::HANDLE,
    data: *const core::ffi::c_void,
) -> u32 {
    use windows_sys::Win32::Storage::FileSystem::{PROGRESS_CANCEL, PROGRESS_CONTINUE};
    let ctx = unsafe { &*(data as *const Ctx) };
    (ctx.progress)(done.max(0) as u64);
    if ctx.cancel.load(Ordering::Relaxed) != 0 { PROGRESS_CANCEL } else { PROGRESS_CONTINUE }
}

/// Copy `src` over `dst`, a temp file this process made and holds open (`held::Temp`), so the
/// path leads to it and nowhere else. `progress` hears the bytes copied of this file so far; a
/// nonzero `cancel` stops mid-file (`ERROR_REQUEST_ABORTED`) and leaves the temp file for its
/// holder to delete.
pub fn copy_over(src: &Path, dst: &Path, cancel: &AtomicI32, progress: &dyn Fn(u64)) -> io::Result<()> {
    use windows_sys::Win32::Storage::FileSystem::CopyFileExW;
    let (s, d) = (wide(src), wide(dst));
    let ctx = Ctx { cancel, progress };
    let ok = unsafe {
        CopyFileExW(
            s.as_ptr(),
            d.as_ptr(),
            Some(on_progress),
            &ctx as *const Ctx as *const core::ffi::c_void,
            cancel.as_ptr(),
            0,
        )
    };
    if ok == 0 { Err(io::Error::last_os_error()) } else { Ok(()) }
}

/// Give a new folder the other side's hidden, system and not-indexed attributes (a hidden `.git`
/// stays hidden), both by their held handles. Best effort. Read-only is left out: on a
/// folder it only flags Explorer customisation, and it can get in the way of moving the folder
/// to old versions.
pub fn copy_dir_attributes(src: &std::fs::File, dst: &std::fs::File) {
    use std::os::windows::fs::MetadataExt;
    use windows_sys::Win32::Storage::FileSystem::{FILE_ATTRIBUTE_HIDDEN, FILE_ATTRIBUTE_NOT_CONTENT_INDEXED, FILE_ATTRIBUTE_SYSTEM};
    let keep = FILE_ATTRIBUTE_HIDDEN | FILE_ATTRIBUTE_SYSTEM | FILE_ATTRIBUTE_NOT_CONTENT_INDEXED;
    if let (Ok(a), Ok(cur)) = (src.metadata(), dst.metadata()) {
        let a = a.file_attributes();
        if a & keep != 0 {
            let _ = crate::held::set_attributes(dst, cur.file_attributes() | (a & keep));
        }
    }
}

/// Size and modified time (ticks) of a file, without following a link.
pub fn stat(path: &Path) -> io::Result<(u64, u64)> {
    use std::os::windows::fs::MetadataExt;
    let m = std::fs::symlink_metadata(path)?;
    Ok((m.file_size(), m.last_write_time()))
}

/// What a file is now: size, modified time (ticks), its file id (0 when the file system has
/// none) and whether it is a folder. One open, never through a link.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Stat {
    pub size: u64,
    pub mtime: u64,
    pub id: u64,
    pub dir: bool,
    /// The volume's serial number (with `id`: the same file, whatever path led to it).
    pub volume: u32,
}

pub fn stat_id(path: &Path) -> io::Result<Stat> {
    stat_with(path, false)
}

/// The same through a link to what it points at (a side's own folder may be a junction).
pub fn stat_id_followed(path: &Path) -> io::Result<Stat> {
    stat_with(path, true)
}

fn stat_with(path: &Path, follow: bool) -> io::Result<Stat> {
    use windows_sys::Win32::Foundation::{CloseHandle, INVALID_HANDLE_VALUE};
    use windows_sys::Win32::Storage::FileSystem::{
        CreateFileW, FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT, FILE_READ_ATTRIBUTES, FILE_SHARE_DELETE, FILE_SHARE_READ, FILE_SHARE_WRITE, OPEN_EXISTING,
    };
    let w = wide(path);
    unsafe {
        let h = CreateFileW(
            w.as_ptr(),
            FILE_READ_ATTRIBUTES,
            FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
            std::ptr::null(),
            OPEN_EXISTING,
            FILE_FLAG_BACKUP_SEMANTICS | if follow { 0 } else { FILE_FLAG_OPEN_REPARSE_POINT },
            std::ptr::null_mut(),
        );
        if h == INVALID_HANDLE_VALUE {
            return Err(io::Error::last_os_error());
        }
        let r = stat_raw(h);
        CloseHandle(h);
        r
    }
}

/// The same of a file this process holds open.
pub fn stat_of(f: &std::fs::File) -> io::Result<Stat> {
    use std::os::windows::io::AsRawHandle;
    stat_raw(f.as_raw_handle() as windows_sys::Win32::Foundation::HANDLE)
}

fn stat_raw(h: windows_sys::Win32::Foundation::HANDLE) -> io::Result<Stat> {
    use windows_sys::Win32::Storage::FileSystem::{BY_HANDLE_FILE_INFORMATION, FILE_ATTRIBUTE_DIRECTORY, GetFileInformationByHandle};
    unsafe {
        let mut info: BY_HANDLE_FILE_INFORMATION = std::mem::zeroed();
        if GetFileInformationByHandle(h, &mut info) == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(Stat {
            size: ((info.nFileSizeHigh as u64) << 32) | info.nFileSizeLow as u64,
            mtime: ((info.ftLastWriteTime.dwHighDateTime as u64) << 32) | info.ftLastWriteTime.dwLowDateTime as u64,
            id: ((info.nFileIndexHigh as u64) << 32) | info.nFileIndexLow as u64,
            dir: info.dwFileAttributes & FILE_ATTRIBUTE_DIRECTORY != 0,
            volume: info.dwVolumeSerialNumber,
        })
    }
}

/// Which folder a path leads to (through links), to tell two paths to one folder apart from
/// two folders: the volume's full serial and the 128-bit file id (`FileIdInfo`), and the
/// volume's GUID name where Windows has one (local volumes). A cloned disk keeps the serial and
/// the root's id, but is mounted as a volume of its own.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Identity {
    pub volume: u64,
    pub file: [u8; 16],
    /// From `FileIdInfo` (else the 32-bit serial and 64-bit index of `GetFileInformationByHandle`).
    pub full: bool,
    pub guid: Option<String>,
}

impl Identity {
    /// The same file or folder. A zero id or serial is unknown, never "the same".
    pub fn same(&self, o: &Identity) -> bool {
        if self.volume == 0 || o.volume == 0 {
            return false;
        }
        let ids = if self.full && o.full {
            self.volume == o.volume && self.file == o.file
        } else {
            // One side only told the short form (some shares): compare that much of both.
            self.volume as u32 == o.volume as u32 && self.file[..8] == o.file[..8]
        };
        ids && self.file != [0; 16] && match (&self.guid, &o.guid) {
            (Some(a), Some(b)) => a.eq_ignore_ascii_case(b),
            _ => true, // a share has no GUID name: its serial and id are all there is
        }
    }
}

pub fn identity(path: &Path) -> io::Result<Identity> {
    use windows_sys::Win32::Foundation::{CloseHandle, INVALID_HANDLE_VALUE};
    use windows_sys::Win32::Storage::FileSystem::{
        BY_HANDLE_FILE_INFORMATION, CreateFileW, FILE_FLAG_BACKUP_SEMANTICS, FILE_ID_INFO, FILE_READ_ATTRIBUTES, FILE_SHARE_DELETE, FILE_SHARE_READ, FILE_SHARE_WRITE, FileIdInfo,
        GetFileInformationByHandle, GetFileInformationByHandleEx, GetFinalPathNameByHandleW, OPEN_EXISTING, VOLUME_NAME_GUID,
    };
    let w = wide(path);
    unsafe {
        let h = CreateFileW(w.as_ptr(), FILE_READ_ATTRIBUTES, FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE, std::ptr::null(), OPEN_EXISTING, FILE_FLAG_BACKUP_SEMANTICS, std::ptr::null_mut());
        if h == INVALID_HANDLE_VALUE {
            return Err(io::Error::last_os_error());
        }
        let mut id: FILE_ID_INFO = std::mem::zeroed();
        let r = if GetFileInformationByHandleEx(h, FileIdInfo, (&mut id as *mut FILE_ID_INFO).cast(), std::mem::size_of::<FILE_ID_INFO>() as u32) != 0 {
            Ok((id.VolumeSerialNumber, id.FileId.Identifier, true))
        } else {
            let mut info: BY_HANDLE_FILE_INFORMATION = std::mem::zeroed();
            if GetFileInformationByHandle(h, &mut info) != 0 {
                let mut file = [0u8; 16];
                file[..8].copy_from_slice(&(((info.nFileIndexHigh as u64) << 32) | info.nFileIndexLow as u64).to_le_bytes());
                Ok((info.dwVolumeSerialNumber as u64, file, false))
            } else {
                Err(io::Error::last_os_error())
            }
        };
        let mut buf = vec![0u16; 1024];
        let mut n = GetFinalPathNameByHandleW(h, buf.as_mut_ptr(), buf.len() as u32, VOLUME_NAME_GUID) as usize;
        if n >= buf.len() {
            buf = vec![0u16; n + 1]; // a long path: the size it needs
            n = GetFinalPathNameByHandleW(h, buf.as_mut_ptr(), buf.len() as u32, VOLUME_NAME_GUID) as usize;
        }
        CloseHandle(h);
        let (volume, file, full) = r?;
        // `\\?\Volume{...}\rest`: the volume part is all that is kept.
        let guid = (n > 0 && n < buf.len()).then(|| String::from_utf16_lossy(&buf[..n])).and_then(|s| s.find('}').map(|k| s[..=k].to_string()));
        Ok(Identity { volume, file, full, guid })
    }
}

/// Do two files hold the same bytes? Read side by side in 1 MB blocks, stopping at the first
/// difference. `progress` hears the bytes of `a` read so far; a nonzero `cancel` stops it
/// (`ERROR_REQUEST_ABORTED`).
pub fn same_content(a: &Path, b: &Path, cancel: &AtomicI32, progress: &dyn Fn(u64)) -> io::Result<bool> {
    use std::io::Read;
    use std::os::windows::fs::OpenOptionsExt;
    const FILE_FLAG_SEQUENTIAL_SCAN: u32 = 0x0800_0000;
    let open = |p: &Path| std::fs::OpenOptions::new().read(true).share_mode(1 | 2 | 4).custom_flags(FILE_FLAG_SEQUENTIAL_SCAN).open(p);
    let (mut fa, mut fb) = (open(a)?, open(b)?);
    if fa.metadata()?.len() != fb.metadata()?.len() {
        return Ok(false);
    }
    let (mut ba, mut bb) = (vec![0u8; 1 << 20], vec![0u8; 1 << 20]);
    let mut done = 0u64;
    loop {
        if cancel.load(Ordering::Relaxed) != 0 {
            return Err(io::Error::from_raw_os_error(ERROR_REQUEST_ABORTED));
        }
        let n = read_full(&mut fa, &mut ba)?;
        let m = read_full(&mut fb, &mut bb)?;
        if n != m || ba[..n] != bb[..m] {
            return Ok(false);
        }
        if n == 0 {
            return Ok(true);
        }
        done += n as u64;
        progress(done);
    }
    fn read_full(f: &mut std::fs::File, buf: &mut [u8]) -> io::Result<usize> {
        let mut got = 0;
        while got < buf.len() {
            match f.read(&mut buf[got..]) {
                Ok(0) => break,
                Ok(k) => got += k,
                Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
                Err(e) => return Err(e),
            }
        }
        Ok(got)
    }
}
