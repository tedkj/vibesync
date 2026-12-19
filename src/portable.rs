//! Portable mode, for a USB stick (VibeRepos', copied). Decided at start, before any prefs are
//! read: VibeSync is portable when a file named `portable` (exactly, any case, no extension; a
//! folder does not count) sits next to the exe, or the exe's volume is removable (`GetDriveTypeW`
//! DRIVE_REMOVABLE, or its disk reports a USB, SD or MMC bus through `IOCTL_STORAGE_QUERY_PROPERTY`
//! on the volume opened with no access rights). The PC's own disk is never a stick: the volume
//! Windows is on and the one the user's Local AppData folder is on do not count as removable,
//! whatever they report (a laptop's built-in eMMC storage, Windows started from a USB disk), so an
//! installed copy there stays installed; only the `portable` file makes a copy on them portable.
//! Then its settings and pairs live in
//! `<exe folder>\VibeSync-data\config\` and each pair's sync record and the command line's runs in
//! `<exe folder>\VibeSync-data\local\`, made on the first write, and nothing goes to the PC's
//! profile or registry. A folder it cannot write to reads what is saved there and keeps every
//! change in memory.
//!
//! The exe's path is its final path (a junction or a subst drive resolved), so the marker and the
//! data folder are where the exe really is.

use std::path::{Path, PathBuf};

/// The data folder's name beside the exe.
pub const DATA: &str = "VibeSync-data";

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Mode {
    /// Installed (or run from a fixed disk): the profile's folders.
    Installed,
    /// Portable, settings beside the exe.
    Portable { dir: PathBuf },
    /// Portable, but the exe's folder cannot be written: what is saved is read, changes stay in
    /// memory.
    ReadOnly { dir: PathBuf },
}

impl Mode {
    pub fn portable(&self) -> bool {
        !matches!(self, Mode::Installed)
    }

    /// The exe's folder of a portable copy.
    pub fn dir(&self) -> Option<&Path> {
        match self {
            Mode::Installed => None,
            Mode::Portable { dir } | Mode::ReadOnly { dir } => Some(dir),
        }
    }

    pub fn read_only(&self) -> bool {
        matches!(self, Mode::ReadOnly { .. })
    }
}

/// The marker's name: `portable`, any case, nothing more.
pub fn is_marker(name: &std::ffi::OsStr) -> bool {
    name.to_str().is_some_and(|n| n.eq_ignore_ascii_case("portable"))
}

/// A file (not a folder) named `portable` in `dir`.
pub fn has_marker(dir: &Path) -> bool {
    let Ok(rd) = std::fs::read_dir(dir) else { return false };
    rd.flatten().take(10_000).any(|e| is_marker(&e.file_name()) && e.file_type().is_ok_and(|t| t.is_file()))
}

/// The bus types that make a disk a stick or a card.
pub fn removable_bus(bus: i32) -> bool {
    use windows_sys::Win32::Storage::FileSystem::{BusTypeMmc, BusTypeSd, BusTypeUsb};
    bus == BusTypeUsb || bus == BusTypeSd || bus == BusTypeMmc
}

/// The root of the volume a path is on (`C:\`, or a folder a volume is mounted at), NUL-ended.
fn volume_root(p: &Path) -> Option<Vec<u16>> {
    use windows_sys::Win32::Storage::FileSystem::GetVolumePathNameW;
    let w = crate::host::wide_path(p);
    let mut root = vec![0u16; 1024];
    // SAFETY: NUL-terminated in, a buffer and its length out.
    (unsafe { GetVolumePathNameW(w.as_ptr(), root.as_mut_ptr(), root.len() as u32) } != 0).then_some(root)
}

/// A volume's own name (`\\?\Volume{...}\`), which stays the same whatever letter the volume has;
/// None when Windows gives none (a share, a subst drive).
fn volume_name(root: &[u16]) -> Option<String> {
    use windows_sys::Win32::Storage::FileSystem::GetVolumeNameForVolumeMountPointW;
    let mut name = [0u16; 64];
    // SAFETY: the root (NUL-terminated), a buffer of 50+ units.
    if unsafe { GetVolumeNameForVolumeMountPointW(root.as_ptr(), name.as_mut_ptr(), name.len() as u32) } == 0 {
        return None;
    }
    let n = name.iter().position(|&c| c == 0).unwrap_or(0);
    (n > 0).then(|| String::from_utf16_lossy(&name[..n]))
}

/// The names of the PC's own volumes: the one the Windows folder is on and the one the user's
/// Local AppData folder is on (where an installed copy and its data live). Each is asked only of
/// a path with a drive letter that is not a network drive (Windows' drive table, read locally),
/// so a profile redirected to a share is never contacted; a name that cannot be read is None.
fn pcs_volumes() -> [Option<String>; 2] {
    use windows_sys::Win32::Storage::FileSystem::GetDriveTypeW;
    use windows_sys::Win32::UI::Shell::FOLDERID_LocalAppData;
    let name = |p: Option<PathBuf>| {
        let p = p?;
        let letter = drive_of(&p)?;
        let drive = [letter as u16, u16::from(b':'), u16::from(b'\\'), 0];
        // SAFETY: a NUL-ended root path; nothing is opened.
        if unsafe { GetDriveTypeW(drive.as_ptr()) } == 4 {
            return None; // DRIVE_REMOTE
        }
        volume_name(&volume_root(&p)?)
    };
    let local = crate::host::known_folder_unverified(&FOLDERID_LocalAppData).or_else(|| std::env::var_os("LOCALAPPDATA").map(PathBuf::from));
    [name(crate::host::windows_dir(false)), name(local)]
}

/// Whether the exe's volume is one of the PC's own, by volume name (`own`: `pcs_volumes`). The
/// PC's own disk is never a stick, whatever its drive type or bus says: a laptop's built-in eMMC
/// storage reports an SD or MMC bus, and Windows started from a USB disk a USB one. A name that
/// could not be read matches nothing.
pub fn pcs_own_volume(exe: Option<&str>, own: &[Option<String>]) -> bool {
    exe.is_some_and(|e| own.iter().flatten().any(|o| o.eq_ignore_ascii_case(e)))
}

/// The exe's volume is removable: by drive type, or by its disk's bus. Never the PC's own disk
/// (`pcs_own_volume`), which is asked first.
pub fn on_removable(exe: &Path) -> bool {
    use windows_sys::Win32::Foundation::{CloseHandle, INVALID_HANDLE_VALUE};
    use windows_sys::Win32::Storage::FileSystem::*;
    use windows_sys::Win32::System::IO::DeviceIoControl;
    use windows_sys::Win32::System::Ioctl::{IOCTL_STORAGE_QUERY_PROPERTY, PropertyStandardQuery, STORAGE_DEVICE_DESCRIPTOR, STORAGE_PROPERTY_QUERY, StorageDeviceProperty};
    let Some(root) = volume_root(exe) else { return false };
    let name = volume_name(&root);
    if pcs_own_volume(name.as_deref(), &pcs_volumes()) {
        return false;
    }
    // SAFETY: the root just read.
    if unsafe { GetDriveTypeW(root.as_ptr()) } == 2 {
        return true; // DRIVE_REMOVABLE
    }
    let Some(name) = name else { return false };
    // `\\?\Volume{…}\` without its last backslash opens the volume itself.
    let mut dev: Vec<u16> = name.trim_end_matches('\\').encode_utf16().collect();
    dev.push(0);
    // SAFETY: no access rights asked: a query of the device only; closed below.
    let h = unsafe { CreateFileW(dev.as_ptr(), 0, FILE_SHARE_READ | FILE_SHARE_WRITE, std::ptr::null(), OPEN_EXISTING, 0, std::ptr::null_mut()) };
    if h == INVALID_HANDLE_VALUE {
        return false;
    }
    let q = STORAGE_PROPERTY_QUERY { PropertyId: StorageDeviceProperty, QueryType: PropertyStandardQuery, AdditionalParameters: [0] };
    let mut out = [0u64; 128];
    let mut got = 0u32;
    // SAFETY: the query in, a 1 KiB aligned buffer out; the handle closed below.
    let ok = unsafe { DeviceIoControl(h, IOCTL_STORAGE_QUERY_PROPERTY, (&q as *const STORAGE_PROPERTY_QUERY).cast(), size_of::<STORAGE_PROPERTY_QUERY>() as u32, out.as_mut_ptr().cast(), 1024, &mut got, std::ptr::null_mut()) } != 0;
    // SAFETY: the handle opened above, closed once.
    unsafe { CloseHandle(h) };
    if !ok || (got as usize) < size_of::<STORAGE_DEVICE_DESCRIPTOR>() {
        return false;
    }
    // SAFETY: the buffer holds a descriptor of at least its own size, 8-aligned.
    let d = unsafe { &*(out.as_ptr() as *const STORAGE_DEVICE_DESCRIPTOR) };
    removable_bus(d.BusType)
}

/// The folder can be written: a probe file of this process's own, made create-new and removed.
/// The window's alone: the command line never writes a probe.
pub fn writable(dir: &Path) -> bool {
    let probe = dir.join(format!("VibeSync-write-test.{}.tmp", std::process::id()));
    match std::fs::OpenOptions::new().write(true).create_new(true).open(&probe) {
        Ok(f) => {
            drop(f);
            let _ = std::fs::remove_file(&probe);
            true
        }
        Err(_) => false,
    }
}

/// The exe's final path: a junction, symbolic link or subst drive on the way resolved (the
/// `\\?\` prefix dropped again). The path as given when it cannot be resolved. About's install
/// check reads the exe and the uninstaller beside it by this path too.
pub fn final_path(exe: &Path) -> PathBuf {
    use windows_sys::Win32::Foundation::{CloseHandle, INVALID_HANDLE_VALUE};
    use windows_sys::Win32::Storage::FileSystem::{CreateFileW, FILE_FLAG_BACKUP_SEMANTICS, FILE_NAME_NORMALIZED, FILE_SHARE_DELETE, FILE_SHARE_READ, FILE_SHARE_WRITE, GetFinalPathNameByHandleW, OPEN_EXISTING, VOLUME_NAME_DOS};
    let w = crate::host::wide_path(exe);
    // SAFETY: a NUL-terminated path; no access rights asked; closed below.
    let h = unsafe { CreateFileW(w.as_ptr(), 0, FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE, std::ptr::null(), OPEN_EXISTING, FILE_FLAG_BACKUP_SEMANTICS, std::ptr::null_mut()) };
    if h == INVALID_HANDLE_VALUE {
        return exe.to_path_buf();
    }
    let mut buf = vec![0u16; 32 * 1024];
    // SAFETY: a buffer of the length given; the handle is open.
    let n = unsafe { GetFinalPathNameByHandleW(h, buf.as_mut_ptr(), buf.len() as u32, FILE_NAME_NORMALIZED | VOLUME_NAME_DOS) } as usize;
    // SAFETY: opened above, closed once.
    unsafe { CloseHandle(h) };
    if n == 0 || n >= buf.len() {
        return exe.to_path_buf();
    }
    strip_verbatim(&buf[..n])
}

/// `\\?\C:\x` as `C:\x`, `\\?\UNC\s\x` as `\\s\x`; other forms as they are.
pub fn strip_verbatim(units: &[u16]) -> PathBuf {
    let pre = |p: &str| p.encode_utf16().collect::<Vec<u16>>();
    if units.starts_with(&pre("\\\\?\\UNC\\")) {
        let mut v = pre("\\\\");
        v.extend_from_slice(&units[8..]);
        crate::host::path_from_wide(&v)
    } else if units.starts_with(&pre("\\\\?\\")) && units.get(5) == Some(&(b':' as u16)) {
        crate::host::path_from_wide(&units[4..])
    } else {
        crate::host::path_from_wide(units)
    }
}

/// The exe's folder when this copy is portable, decided without writing anything: a `portable`
/// file beside the exe, or a removable disk. The command line decides by this alone.
pub fn portable_dir(exe: &Path) -> Option<PathBuf> {
    let dir = exe.parent()?;
    (has_marker(dir) || on_removable(exe)).then(|| dir.to_path_buf())
}

/// The mode for an exe at `exe` (its final path). The window's alone: it writes a probe file.
/// A link at `VibeSync-data`, or at `config` or `local` right under it, makes the copy read-only:
/// nothing is written through it.
pub fn detect(exe: &Path) -> Mode {
    let Some(dir) = portable_dir(exe) else { return Mode::Installed };
    if writable(&dir) && !data_root_is_link(&dir) { Mode::Portable { dir } } else { Mode::ReadOnly { dir } }
}

/// The app's folders of a portable copy.
pub fn paths(dir: &Path) -> crate::host::Paths {
    let data = dir.join(DATA);
    crate::host::Paths { config: data.join("config"), local_data: data.join("local") }
}

/// Makes `<dir>\VibeSync-data`, one folder and nothing above it (an existing one is fine), right
/// before the command line's first write into a portable copy's folders. The shared guard makes
/// the folders below it; a link planted at the name, or at `config` or `local` under it, is refused
/// before that (`data_root_is_link`).
pub fn make_data_root(dir: &Path) -> std::io::Result<()> {
    match std::fs::create_dir(dir.join(DATA)) {
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => Ok(()),
        r => r,
    }
}

/// Whether `<dir>\VibeSync-data`, or the `config` or `local` folder right under it, is a link (a
/// junction or a symbolic link), each judged as itself: everything VibeSync keeps is in those two
/// folders, so a link at any of the three names would lead all of it elsewhere.
pub fn data_root_is_link(dir: &Path) -> bool {
    data_link(dir).is_some()
}

/// The first of `VibeSync-data`, `VibeSync-data\config` and `VibeSync-data\local` that is a link.
pub fn data_link(dir: &Path) -> Option<PathBuf> {
    use std::os::windows::fs::MetadataExt;
    const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;
    let data = dir.join(DATA);
    [data.clone(), data.join("config"), data.join("local")].into_iter().find(|p| std::fs::symlink_metadata(p).is_ok_and(|m| m.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0))
}

/// The drive letter a path is on (`C` for `C:\x`), None for a share or anything else.
pub fn drive_of(p: &Path) -> Option<char> {
    let s = p.as_os_str().to_str()?;
    let b = s.as_bytes();
    (b.len() >= 3 && b[0].is_ascii_alphabetic() && b[1] == b':' && b[2] == b'\\').then(|| (b[0] as char).to_ascii_uppercase())
}

/// The prefix a folder on the stick's own drive is kept with: `?` is never a drive letter, so a
/// kept `?:\Photos` cannot be mistaken for a real path.
const SAME_DRIVE: &str = "?:\\";

/// The drive a portable copy keeps its own drive's folders relative to (`keep_root`): its letter
/// when the copy sits on a removable disk (`stick`: `on_removable`), none on a fixed disk, where
/// only the `portable` file made it portable. A stick's letter changes from PC to PC and its
/// folders travel with it; a fixed disk's folders stay where they are when the copy's folder is
/// moved to another drive, so there every folder is kept with its real letter.
pub fn keep_drive(dir: &Path, stick: bool) -> Option<char> {
    if stick { drive_of(dir) } else { None }
}

/// A folder as it is kept in pairs.json and a pair's sync record. A portable copy on a stick
/// keeps a folder on its own drive relative to that drive (`?:\Photos`), so it still works when
/// the stick gets another letter; every other folder as typed (`exe_drive`: `keep_drive`).
pub fn keep_root(root: &str, exe_drive: Option<char>) -> String {
    match (exe_drive, drive_of(Path::new(root))) {
        (Some(e), Some(d)) if e == d => format!("{SAME_DRIVE}{}", &root[3..]),
        _ => root.to_string(),
    }
}

/// A kept folder as a path: `?:\x` on the exe's drive now (None when the exe has no drive letter).
pub fn resolve_root(kept: &str, exe_drive: Option<char>) -> Option<PathBuf> {
    match kept.strip_prefix(SAME_DRIVE) {
        Some(rest) => exe_drive.map(|d| PathBuf::from(format!("{d}:\\{rest}"))),
        None => Some(PathBuf::from(kept)),
    }
}

/// This PC's id (Windows' MachineGuid, set when Windows was installed), lower case; None when it
/// cannot be read. A portable copy stores it with each pair it saves, so a one-way pair carried to
/// another PC is said to be from there.
pub fn machine_id() -> Option<String> {
    use windows_sys::Win32::System::Registry::{HKEY_LOCAL_MACHINE, RRF_RT_REG_SZ, RRF_SUBKEY_WOW6464KEY, RegGetValueW};
    let key = crate::host::wide("SOFTWARE\\Microsoft\\Cryptography");
    let value = crate::host::wide("MachineGuid");
    let mut buf = [0u16; 128];
    let mut size = std::mem::size_of_val(&buf) as u32;
    // SAFETY: NUL-ended key and value names alive for the call; RRF_RT_REG_SZ lets Windows write
    // only a string, into `buf`, whose size in bytes `size` gives.
    let r = unsafe { RegGetValueW(HKEY_LOCAL_MACHINE, key.as_ptr(), value.as_ptr(), RRF_RT_REG_SZ | RRF_SUBKEY_WOW6464KEY, std::ptr::null_mut(), buf.as_mut_ptr().cast(), &mut size) };
    if r != 0 {
        return None;
    }
    let n = buf.iter().position(|&c| c == 0).unwrap_or(0);
    let id = String::from_utf16_lossy(&buf[..n]).trim().to_ascii_lowercase();
    (!id.is_empty()).then_some(id)
}
