//! Acting through held folders (RF4-4, RF5-1, RF5-3). A step first holds every folder from the
//! side down to where it acts ([`pin`] / [`pin_parents`]); every create, rename and delete it then
//! makes is done relative to the held handle of the folder it acts in (`NtCreateFile` /
//! `NtSetInformationFile` with `RootDirectory`), the part it names never followed
//! (`FILE_OPEN_REPARSE_POINT`). A held folder cannot be renamed (nor one with a held folder or
//! file below it), and one turned into a junction in place (only an empty one can be) refuses
//! the act with `STATUS_REPARSE_POINT_ENCOUNTERED`: whatever changes on the way while a step
//! runs, nothing it does lands outside the side (measured in fix-rf5-partial).
//!
//! On a network share the server resolves the path itself; there the holds are what keeps a
//! folder on the way from being swapped (AUDIT-2, RF5-1).

use std::fs::File;
use std::io;
use std::os::windows::io::{AsRawHandle, FromRawHandle};
use std::path::{Path, PathBuf};
use windows_sys::Wdk::Foundation::OBJECT_ATTRIBUTES;
use windows_sys::Wdk::Storage::FileSystem::{
    FILE_CREATE, FILE_DIRECTORY_FILE, FILE_DISPOSITION_DELETE, FILE_DISPOSITION_IGNORE_READONLY_ATTRIBUTE, FILE_DISPOSITION_INFORMATION, FILE_DISPOSITION_INFORMATION_EX,
    FILE_DISPOSITION_POSIX_SEMANTICS, FILE_NON_DIRECTORY_FILE, FILE_OPEN, FILE_OPEN_REPARSE_POINT, FILE_RENAME_INFORMATION, FILE_SYNCHRONOUS_IO_NONALERT, FileDispositionInformation,
    FileDispositionInformationEx, FileRenameInformation, NtCreateFile, NtSetInformationFile,
};
use windows_sys::Win32::Foundation::{HANDLE, NTSTATUS, OBJ_CASE_INSENSITIVE, RtlNtStatusToDosError, STATUS_REPARSE_POINT_ENCOUNTERED, UNICODE_STRING};
use windows_sys::Win32::System::IO::IO_STATUS_BLOCK;

const SYNCHRONIZE: u32 = 0x0010_0000;
const DELETE: u32 = 0x0001_0000;
/// FILE_LIST_DIRECTORY on a folder.
const READ_DATA: u32 = 0x0001;
const WRITE_DATA: u32 = 0x0002;
const READ_ATTRIBUTES: u32 = 0x0080;
const WRITE_ATTRIBUTES: u32 = 0x0100;
/// A held folder: data access, so that its share mode counts (an open with attribute access only
/// would not keep a rename out).
const HOLD: u32 = READ_DATA | READ_ATTRIBUTES;
const SHARE_RW: u32 = 0x1 | 0x2;
const SHARE_ALL: u32 = 0x1 | 0x2 | 0x4;
const ATTRIBUTE_HIDDEN: u32 = 0x2;
const ATTRIBUTE_NORMAL: u32 = 0x80;
const STATUS_CANNOT_DELETE: NTSTATUS = 0xC000_0121_u32 as i32;

/// The act was refused because a folder it acts in became a link while the step ran.
pub const LINKED: &str = "a folder on the way became a link while the step ran, so VibeSync did not follow it";

/// An act refused because what it would reach is a link, or not what VibeSync made or listed
/// (RF6-1). Left alone; the caller reports it, never takes it for a passing I/O error.
#[derive(Debug)]
pub struct Refused(pub String);

impl std::fmt::Display for Refused {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for Refused {}

fn refusal(msg: impl Into<String>) -> io::Error {
    io::Error::other(Refused(msg.into()))
}

/// Was this error a [`Refused`]?
pub fn refused(e: &io::Error) -> bool {
    e.get_ref().is_some_and(|i| i.is::<Refused>())
}

/// A link (junction, symbolic link, mount point) where a folder should be.
pub fn not_a_folder() -> io::Error {
    refusal("a link is where a folder should be (made since the compare), so VibeSync does not follow it")
}

/// `name` is a link (made since VibeSync looked), so it was left.
fn a_link(name: &str) -> io::Error {
    refusal(format!("{name} is a link, so VibeSync left it alone"))
}

/// `name` is no longer the very file or folder VibeSync made or listed, so it was left.
fn changed(name: &str) -> io::Error {
    refusal(format!("{name} changed since VibeSync made or listed it, so VibeSync left it alone"))
}

fn nt(status: NTSTATUS) -> io::Result<()> {
    if status >= 0 {
        return Ok(());
    }
    if status == STATUS_REPARSE_POINT_ENCOUNTERED {
        return Err(refusal(LINKED));
    }
    // SAFETY: a pure lookup.
    Err(io::Error::from_raw_os_error(unsafe { RtlNtStatusToDosError(status) } as i32))
}

/// `name` (one part of a path, never more) in the folder `dir`, opened or made; `name` itself is
/// never followed, and a `dir` that has become a link refuses it.
fn open_in(dir: HANDLE, name: &str, access: u32, share: u32, disposition: u32, options: u32, attrs: u32) -> io::Result<File> {
    if !crate::scan::name_ok(name) || name.len() > 4096 {
        return Err(io::Error::from_raw_os_error(123));
    }
    let w: Vec<u16> = name.encode_utf16().collect();
    let bytes = (w.len() * 2) as u16;
    let us = UNICODE_STRING { Length: bytes, MaximumLength: bytes, Buffer: w.as_ptr() as *mut u16 };
    let oa = OBJECT_ATTRIBUTES { Length: std::mem::size_of::<OBJECT_ATTRIBUTES>() as u32, RootDirectory: dir, ObjectName: &us, Attributes: OBJ_CASE_INSENSITIVE, ..Default::default() };
    let mut h: HANDLE = std::ptr::null_mut();
    // SAFETY: plain zeroed out-parameter.
    let mut io: IO_STATUS_BLOCK = unsafe { std::mem::zeroed() };
    // SAFETY: every pointer is to a live local; the handle is owned by the File below.
    let st = unsafe {
        NtCreateFile(
            &mut h,
            access | SYNCHRONIZE,
            &oa,
            &mut io,
            std::ptr::null(),
            attrs,
            share,
            disposition,
            options | FILE_OPEN_REPARSE_POINT | FILE_SYNCHRONOUS_IO_NONALERT,
            std::ptr::null(),
            0,
        )
    };
    nt(st)?;
    // SAFETY: a handle NtCreateFile just opened, owned from here on.
    Ok(unsafe { File::from_raw_handle(h as _) })
}

fn raw(f: &File) -> HANDLE {
    f.as_raw_handle() as HANDLE
}

/// The object behind `f` renamed to `name` in the folder `dir`, never replacing.
fn rename_handle(f: &File, dir: HANDLE, name: &str) -> io::Result<()> {
    rename_to(f, dir, name, false)
}

/// [`rename_handle`]; `replace`: a file already called `name` there is replaced (never
/// followed: a link of that name is what goes; a folder refuses it).
fn rename_to(f: &File, dir: HANDLE, name: &str, replace: bool) -> io::Result<()> {
    if !crate::scan::name_ok(name) || name.len() > 4096 {
        return Err(io::Error::from_raw_os_error(123));
    }
    let w: Vec<u16> = name.encode_utf16().collect();
    let len = std::mem::size_of::<FILE_RENAME_INFORMATION>() + w.len() * 2;
    let mut buf = vec![0u64; len.div_ceil(8)];
    let info = buf.as_mut_ptr() as *mut FILE_RENAME_INFORMATION;
    // SAFETY: `buf` is 8-aligned and holds the header and the name; the first byte of Flags is
    // ReplaceIfExists (0: never replace).
    unsafe {
        (*info).Anonymous.Flags = replace as u32;
        (*info).RootDirectory = dir;
        (*info).FileNameLength = (w.len() * 2) as u32;
        std::ptr::copy_nonoverlapping(w.as_ptr(), std::ptr::addr_of_mut!((*info).FileName) as *mut u16, w.len());
    }
    // SAFETY: as above; `io` is a live out-parameter.
    let mut io: IO_STATUS_BLOCK = unsafe { std::mem::zeroed() };
    nt(unsafe { NtSetInformationFile(raw(f), &mut io, info as *const core::ffi::c_void, len as u32, FileRenameInformation) })
}

/// Delete what `f` (opened with DELETE) is, read-only or not, when it closes.
fn dispose(f: &File) -> io::Result<()> {
    let ex = FILE_DISPOSITION_INFORMATION_EX { Flags: FILE_DISPOSITION_DELETE | FILE_DISPOSITION_POSIX_SEMANTICS | FILE_DISPOSITION_IGNORE_READONLY_ATTRIBUTE };
    // SAFETY: live locals of the sizes given.
    let mut io: IO_STATUS_BLOCK = unsafe { std::mem::zeroed() };
    let st = unsafe { NtSetInformationFile(raw(f), &mut io, (&ex as *const FILE_DISPOSITION_INFORMATION_EX).cast(), std::mem::size_of_val(&ex) as u32, FileDispositionInformationEx) };
    if st >= 0 {
        return Ok(());
    }
    // A file system without the extended form (FAT, some shares): read-only cleared, then the
    // plain delete.
    let plain = || {
        let d = FILE_DISPOSITION_INFORMATION { DeleteFile: true };
        // SAFETY: as above.
        let mut io: IO_STATUS_BLOCK = unsafe { std::mem::zeroed() };
        unsafe { NtSetInformationFile(raw(f), &mut io, (&d as *const FILE_DISPOSITION_INFORMATION).cast(), std::mem::size_of_val(&d) as u32, FileDispositionInformation) }
    };
    match plain() {
        STATUS_CANNOT_DELETE => {
            set_attributes(f, attributes(f)? & !0x1)?;
            nt(plain())
        }
        s => nt(s),
    }
}

fn attributes(f: &File) -> io::Result<u32> {
    use std::os::windows::fs::MetadataExt;
    Ok(f.metadata()?.file_attributes())
}

/// Set `f`'s attributes (it needs FILE_WRITE_ATTRIBUTES); its times are left as they are. Only
/// the ones that can be set are passed on (none left: normal).
pub fn set_attributes(f: &File, attrs: u32) -> io::Result<()> {
    use windows_sys::Win32::Storage::FileSystem::{FILE_BASIC_INFO, FileBasicInfo, SetFileInformationByHandle};
    const SETTABLE: u32 = 0x31a7;
    let a = attrs & SETTABLE;
    let info = FILE_BASIC_INFO { FileAttributes: if a == 0 { ATTRIBUTE_NORMAL } else { a }, ..Default::default() };
    // SAFETY: a live local of the size given.
    let ok = unsafe { SetFileInformationByHandle(raw(f), FileBasicInfo, (&info as *const FILE_BASIC_INFO).cast(), std::mem::size_of_val(&info) as u32) };
    if ok == 0 { Err(io::Error::last_os_error()) } else { Ok(()) }
}

fn file_id(f: &File) -> io::Result<(u32, u64)> {
    let s = crate::copy::stat_of(f)?;
    Ok((s.volume, s.id))
}

/// Which file or folder a handle is, whatever its name: the volume's serial and the 128-bit file
/// id (`FILE_ID_INFO`), or the short form where the file system has none (RF6-1).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[cfg_attr(test, derive(Default))]
pub struct Ident {
    volume: u64,
    file: [u8; 16],
}

impl Ident {
    /// The very same one. A zero id is unknown, never "the same".
    pub fn same(&self, o: &Ident) -> bool {
        self == o && self.file != [0; 16]
    }
}

pub fn ident(f: &File) -> io::Result<Ident> {
    use windows_sys::Win32::Storage::FileSystem::{FILE_ID_INFO, FileIdInfo, GetFileInformationByHandleEx};
    // SAFETY: a zeroed out-parameter of the size given.
    let mut id: FILE_ID_INFO = unsafe { std::mem::zeroed() };
    if unsafe { GetFileInformationByHandleEx(raw(f), FileIdInfo, (&mut id as *mut FILE_ID_INFO).cast(), std::mem::size_of::<FILE_ID_INFO>() as u32) } != 0 {
        return Ok(Ident { volume: id.VolumeSerialNumber, file: id.FileId.Identifier });
    }
    let s = crate::copy::stat_of(f)?;
    let mut file = [0u8; 16];
    file[..8].copy_from_slice(&s.id.to_le_bytes());
    Ok(Ident { volume: s.volume as u64, file })
}

/// The entries of a held folder, listed through its handle (names, kinds, file ids). A file
/// system that cannot list by handle with ids (some shares) is listed by the path Windows has
/// for the held handle, without ids.
fn list_of(f: &File) -> io::Result<Vec<crate::plan::Item>> {
    match crate::scan::list_handle(f, None) {
        Err(e) if matches!(e.raw_os_error(), Some(1 | 50 | 87 | 124)) => crate::scan::list_plain(&final_path(f)?),
        r => r,
    }
}

/// Folders held open for one step (RF4-4), from the side down, and the acts a step makes in
/// them (RF5-1). Dropped when the step is done.
#[must_use = "the folders are only held while this lives"]
pub struct Pinned {
    /// The side's own folder (it may be a link: it is what the user picked). Only an anchor
    /// for the acts below it; it shares delete, so it holds nothing back itself.
    side: File,
    held: Vec<File>,
    /// Every part up to the step's target was a folder (a file on the way leaves it false).
    whole: bool,
    /// The step's own target is held too (the last of `held`).
    last: bool,
    /// For the test probe only (`At`): read by no code that ships, nor by the published source
    /// (its tests are not in it).
    #[allow(dead_code)]
    at: At,
}

/// Test only: where a step acts, the side and the parts held, for `probe` (RF5-2). Nothing in a
/// build that ships. A type and its maker, each in a pair, so that the published source (tests
/// out) keeps one side of each (X15PUB-4).
#[cfg(not(test))]
type At = ();
#[cfg(test)]
type At = (PathBuf, Vec<String>);

#[cfg(not(test))]
fn at(_: &Path, _: &[&str]) -> At {}
#[cfg(test)]
fn at(root: &Path, parts: &[&str]) -> At {
    (root.to_path_buf(), parts.iter().map(|s| s.to_string()).collect())
}

/// No link on the way from the side `root` to `root\rel`, held so for the step (RIN4-3, RF4-4):
/// every folder between them (and `rel` itself when `last`) is opened from the side down, each
/// relative to the one above it and without following it, its type read on the handle, and the
/// handle held without delete sharing until the returned guard drops. A held folder cannot be
/// renamed (nor can one with a held folder below it), so none can be swapped for a junction
/// between the check and the step; and the step acts through the handles (RF5-1), so one
/// turned into a junction in place cannot carry it away either. A junction, symbolic link or
/// mount point at any level is refused. The side's own folder may be a link (it is what the user
/// picked) and is not held. A part that is not there is an error (NotFound). A file on the way
/// is held and left for the step to fail on. The step's own target is not held unless `last` (a
/// source that is only read).
pub fn pin(root: &Path, rel: &str, last: bool) -> io::Result<Pinned> {
    walk(root, rel, last, false)
}

/// The folders above `rel` in the side `root`, made where missing, each made inside the held
/// folder above it and held itself before the next one is made in it (RF4-4, RF5-1): nothing is
/// made outside the side. The side itself is never made: a side that went away does not come
/// back as an empty skeleton.
pub fn pin_parents(root: &Path, rel: &str) -> io::Result<Pinned> {
    if !crate::scan::long(root).is_dir() {
        return Err(io::Error::from_raw_os_error(3));
    }
    walk(root, rel, false, true)
}

fn open_side(root: &Path) -> io::Result<File> {
    use std::os::windows::fs::OpenOptionsExt;
    const BACKUP_SEMANTICS: u32 = 0x0200_0000;
    std::fs::OpenOptions::new().access_mode(HOLD | SYNCHRONIZE).share_mode(SHARE_ALL).custom_flags(BACKUP_SEMANTICS).open(crate::scan::long(root))
}

fn walk(root: &Path, rel: &str, last: bool, make: bool) -> io::Result<Pinned> {
    walk_with(root, rel, last, make, SHARE_RW)
}

/// `walk`, each step opened with `share` (the window's steps: `SHARE_RW`, no delete sharing, so a
/// held folder cannot be renamed; the command line's reads: `SHARE_ALL`, holding nothing back).
fn walk_with(root: &Path, rel: &str, last: bool, make: bool, share: u32) -> io::Result<Pinned> {
    let parts: Vec<&str> = rel.split('\\').filter(|p| !p.is_empty()).collect();
    let upto = if last { parts.len() } else { parts.len().saturating_sub(1) };
    let side = open_side(root)?;
    let mut held: Vec<File> = Vec::new();
    let mut whole = true;
    for (k, part) in parts[..upto].iter().enumerate() {
        let dir = raw(held.last().unwrap_or(&side));
        let f = match open_in(dir, part, HOLD, share, FILE_OPEN, 0, 0) {
            Err(e) if make && e.kind() == io::ErrorKind::NotFound => {
                // Made inside the folder held just above it (or the side), then held itself.
                match open_in(dir, part, HOLD, share, FILE_CREATE, FILE_DIRECTORY_FILE, 0) {
                    Err(e) if e.kind() == io::ErrorKind::AlreadyExists => open_in(dir, part, HOLD, share, FILE_OPEN, 0, 0)?,
                    r => r?,
                }
            }
            r => r?,
        };
        let m = f.metadata()?;
        if m.file_type().is_symlink() {
            return Err(refusal(format!("{} is a link (made since the compare), so VibeSync does not follow it", parts[..=k].join("\\"))));
        }
        let dir = m.is_dir();
        held.push(f);
        if !dir {
            if make {
                return Err(io::Error::other(format!("{} is a file where a folder should be", parts[..=k].join("\\"))));
            }
            whole = last && k + 1 == parts.len();
            break;
        }
    }
    Ok(Pinned { side, held, whole, last, at: at(root, &parts[..upto]) })
}

/// The folder `rel` of the side `root` and every folder above it held, for acts inside it (its
/// entries listed, read, made and deleted through its handle; RF6-1). Never made: a part not
/// there is NotFound. A link at any level is refused, and so is a file at `rel`.
pub fn pin_in(root: &Path, rel: &str) -> io::Result<Pinned> {
    let mut p = walk(root, rel, true, false)?;
    let n = rel.split('\\').filter(|p| !p.is_empty()).count();
    if !p.whole || p.held.len() != n || !p.held.last().map_or(Ok(true), |f| f.metadata().map(|m| m.is_dir()))? {
        return Err(io::Error::from_raw_os_error(267)); // ERROR_DIRECTORY
    }
    p.last = false;
    Ok(p)
}

/// A folder of a side, opened for reading only (VibeSync-cli.exe's): every step from the side down
/// opened relative to the one above it, never followed, a link at any level refused, a file at
/// `rel` refused, as [`pin_in`]; but each shared for reading, writing and deleting, so that while
/// it is read nothing in the side is kept from being renamed, moved or deleted (the window's own
/// compare holds nothing either). It has no method that writes, renames or removes.
pub struct Seen {
    side: File,
    held: Vec<File>,
}

/// The folder `rel` of the side `root`, for reading only ([`Seen`]). A part not there is NotFound.
pub fn look_in(root: &Path, rel: &str) -> io::Result<Seen> {
    let p = walk_with(root, rel, true, false, SHARE_ALL)?;
    let n = rel.split('\\').filter(|p| !p.is_empty()).count();
    if !p.whole || p.held.len() != n || !p.held.last().map_or(Ok(true), |f| f.metadata().map(|m| m.is_dir()))? {
        return Err(io::Error::from_raw_os_error(267)); // ERROR_DIRECTORY
    }
    Ok(Seen { side: p.side, held: p.held })
}

/// The file `rel` of the side `root`, opened to read it (VibeSync-cli.exe's content compare): every
/// folder on the way and the file itself opened as [`look_in`] opens them (relative, never
/// followed, a link refused, sharing everything), the folders let go once the file is open. A
/// folder at `rel` is refused (ERROR_DIRECTORY).
pub fn look_at(root: &Path, rel: &str) -> io::Result<File> {
    let mut p = walk_with(root, rel, true, false, SHARE_ALL)?;
    let n = rel.split('\\').filter(|p| !p.is_empty()).count();
    if n == 0 || !p.whole || p.held.len() != n {
        return Err(io::Error::from_raw_os_error(3));
    }
    let f = p.held.pop().expect("n > 0 parts held");
    if f.metadata()?.is_dir() {
        return Err(io::Error::from_raw_os_error(267));
    }
    Ok(f)
}

/// VibeSync-cli.exe's hold on a side on a network share or a mapped drive, for one apply (the
/// window holds a step's folders only while that step runs): every folder from the share's (or the
/// drive's) root down to the side opened as [`pin_in`] opens them (each relative to the one above
/// it, never followed, a link at any level refused) and held without delete sharing until it
/// drops, so the server keeps the side and every folder on the way from being renamed, moved or
/// removed meanwhile; with `store`, the side's `.vibesync` made where missing (as a step makes a
/// folder, inside the held side), hidden as the engine makes it, and held the same way. It has no
/// method that writes; [`Kept::unmake`] takes away a `.vibesync` it made while it is empty (the
/// sync did not start), opened again by the held side's handle: a server without file ids too.
pub struct Kept {
    chain: Pinned,
    store: Option<File>,
    /// `.vibesync` was made by this hold: its identity (a zero one where the server gives none).
    made: Option<Ident>,
}

/// The side `root\rel` held for an apply ([`Kept`]); `root` is the share's or the drive's root.
/// A part not there is NotFound; a link where `.vibesync` goes is refused ([`refused`]), a file
/// there is AlreadyExists.
pub fn keep(root: &Path, rel: &str, store: bool) -> io::Result<Kept> {
    let chain = pin_in(root, rel)?;
    let (mut held, mut made) = (None, None);
    if store {
        let (f, new) = chain.make_dir(crate::plan::STORE_DIR)?;
        if new {
            chain.hide(crate::plan::STORE_DIR);
            made = Some(ident(&f).unwrap_or(Ident { volume: 0, file: [0; 16] }));
        }
        held = Some(f);
    }
    Ok(Kept { chain, store: held, made })
}

impl Kept {
    /// The side's own folder, held.
    pub fn folder(&self) -> io::Result<&File> {
        self.chain.dir_file()
    }

    /// The side's `.vibesync`, held (with `store`).
    pub fn store(&self) -> Option<&File> {
        self.store.as_ref()
    }

    /// `.vibesync` was made by this hold.
    pub fn made(&self) -> bool {
        self.made.is_some()
    }

    /// The `.vibesync` this hold made, removed again while it is empty (a folder with anything in
    /// it is refused by Windows and stays): its hold let go, then opened again by the held side's
    /// handle as itself (a link there is refused); where both identities are known they must be
    /// one, and a server that gives no file id has the folder taken as the one made (the side
    /// stays held, so nothing can be swapped in above it).
    pub fn unmake(&mut self) {
        let Some(made) = self.made.take() else { return };
        self.store = None;
        let Ok(dir) = self.chain.dir() else { return };
        let Ok(f) = open_in(dir, crate::plan::STORE_DIR, DELETE | READ_ATTRIBUTES, SHARE_ALL, FILE_OPEN, FILE_DIRECTORY_FILE, 0) else { return };
        let real = f.metadata().is_ok_and(|m| m.is_dir() && !m.file_type().is_symlink());
        let known = |i: &Ident| i.file != [0; 16];
        let same = match ident(&f) {
            Ok(now) if known(&now) && known(&made) => now.same(&made),
            _ => true,
        };
        if real && same {
            let _ = dispose(&f);
        }
    }
}

impl Seen {
    fn dir(&self) -> &File {
        self.held.last().unwrap_or(&self.side)
    }

    /// The folder's entries, listed through its handle (as [`Pinned::list`]).
    pub fn list(&self) -> io::Result<Vec<crate::plan::Item>> {
        list_of(self.dir())
    }

    /// The file `name` in the folder read, at most `max` bytes (larger: InvalidData), and which
    /// file it is; a link of that name is refused, never followed (as [`Pinned::read_small`]).
    pub fn read_small(&self, name: &str, max: u64) -> io::Result<(Vec<u8>, Ident)> {
        use std::io::Read;
        let f = open_in(raw(self.dir()), name, READ_DATA | READ_ATTRIBUTES, SHARE_ALL, FILE_OPEN, FILE_NON_DIRECTORY_FILE, 0)?;
        if f.metadata()?.file_type().is_symlink() {
            return Err(a_link(name));
        }
        let mut b = Vec::new();
        (&f).take(max + 1).read_to_end(&mut b)?;
        if b.len() as u64 > max {
            return Err(io::Error::new(io::ErrorKind::InvalidData, "larger than a marker"));
        }
        Ok((b, ident(&f)?))
    }
}

/// The last part of a side-relative path.
pub fn leaf(rel: &str) -> &str {
    rel.rsplit('\\').next().unwrap_or(rel)
}

impl Pinned {
    /// The held folder the step's target is in (the side itself for a target at its top).
    fn dir_file(&self) -> io::Result<&File> {
        if !self.whole {
            return Err(io::Error::from_raw_os_error(3)); // a file on the way
        }
        let k = if self.last { self.held.len().saturating_sub(1) } else { self.held.len() };
        Ok(if k == 0 { &self.side } else { &self.held[k - 1] })
    }

    fn dir(&self) -> io::Result<HANDLE> {
        self.dir_file().map(raw)
    }

    /// The entries of the held folder, listed through its handle.
    pub fn list(&self) -> io::Result<Vec<crate::plan::Item>> {
        list_of(self.dir_file()?)
    }

    /// The file `name` in the held folder read, at most `max` bytes (larger: InvalidData), and
    /// which file it is. A link of that name is refused, never followed.
    pub fn read_small(&self, name: &str, max: u64) -> io::Result<(Vec<u8>, Ident)> {
        use std::io::Read;
        let f = open_in(self.dir()?, name, READ_DATA | READ_ATTRIBUTES, SHARE_ALL, FILE_OPEN, FILE_NON_DIRECTORY_FILE, 0)?;
        if f.metadata()?.file_type().is_symlink() {
            return Err(a_link(name));
        }
        let mut b = Vec::new();
        (&f).take(max + 1).read_to_end(&mut b)?;
        if b.len() as u64 > max {
            return Err(io::Error::new(io::ErrorKind::InvalidData, "larger than a marker"));
        }
        Ok((b, ident(&f)?))
    }

    /// `name` in the held folder is a real folder, or not there; a link or a file is refused.
    pub fn real_or_absent(&self, name: &str) -> io::Result<()> {
        match open_in(self.dir()?, name, READ_ATTRIBUTES, SHARE_ALL, FILE_OPEN, 0, 0) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
            Err(e) => Err(e),
            Ok(f) => {
                // Gone between the open and the look (measured on a NAS share with both sides on
                // it: the `versions` folder the sync's unclaim had just removed still opened, and
                // its look answered not found, so the pair's marker was never written): absent.
                let m = match f.metadata() {
                    Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(()),
                    r => r?,
                };
                if m.file_type().is_symlink() || !m.is_dir() { Err(refusal(format!("{name} is a link or not a folder, so VibeSync does not use it"))) } else { Ok(()) }
            }
        }
    }

    /// The step's own target, held (`pin` with `last`).
    pub fn target(&self) -> Option<&File> {
        (self.last && self.whole).then(|| self.held.last()).flatten()
    }

    fn before(&self, _kind: &'static str, _name: &str) {
    }

    /// Is `name` there in the held folder (anything of that name, a link included)?
    pub fn exists(&self, name: &str) -> io::Result<()> {
        open_in(self.dir()?, name, READ_ATTRIBUTES, SHARE_ALL, FILE_OPEN, 0, 0).map(drop)
    }

    /// The folder `name` made in the held folder, or the real folder already there (a link
    /// there is refused): its handle, with the right to set its attributes, and whether it was
    /// made.
    pub fn make_dir(&self, name: &str) -> io::Result<(File, bool)> {
        let dir = self.dir()?;
        self.before("mkdir", name);
        match open_in(dir, name, HOLD | WRITE_ATTRIBUTES, SHARE_RW, FILE_CREATE, FILE_DIRECTORY_FILE, 0) {
            Ok(f) => Ok((f, true)),
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {
                let f = open_in(dir, name, HOLD | WRITE_ATTRIBUTES, SHARE_RW, FILE_OPEN, 0, 0)?;
                let m = f.metadata()?;
                if m.file_type().is_symlink() {
                    return Err(not_a_folder());
                }
                if !m.is_dir() {
                    return Err(e);
                }
                Ok((f, false))
            }
            Err(e) => Err(e),
        }
    }

    /// `name` in this held folder renamed to `to_name` in the held folder `to` (the same one
    /// for a rename in place), never replacing; a folder moves whole. The handle it was moved
    /// by, to read what is there now.
    pub fn rename(&self, name: &str, to: &Pinned, to_name: &str) -> io::Result<File> {
        let (from, dir) = (self.dir()?, to.dir()?);
        to.before("rename", to_name);
        let f = open_in(from, name, DELETE | READ_ATTRIBUTES, SHARE_ALL, FILE_OPEN, 0, 0)?;
        rename_handle(&f, dir, to_name)?;
        Ok(f)
    }

    /// `name` in this held folder deleted: a file, or an empty folder when `folder`. A link of
    /// that name is refused (it is not what the step was to delete).
    pub fn remove(&self, name: &str, folder: bool) -> io::Result<()> {
        let dir = self.dir()?;
        self.before("remove", name);
        let f = open_in(dir, name, DELETE | READ_ATTRIBUTES | WRITE_ATTRIBUTES, SHARE_ALL, FILE_OPEN, if folder { FILE_DIRECTORY_FILE } else { FILE_NON_DIRECTORY_FILE }, 0)?;
        if f.metadata()?.file_type().is_symlink() {
            return Err(not_a_folder());
        }
        dispose(&f)
    }

    /// A new file `name` in the held folder holding `data`, made hidden if `hidden`: which file
    /// it is. AlreadyExists if anything of that name is there.
    pub fn create_new(&self, name: &str, data: &[u8], hidden: bool) -> io::Result<Ident> {
        use std::io::Write;
        let dir = self.dir()?;
        self.before("create", name);
        let mut f = open_in(dir, name, WRITE_DATA | READ_ATTRIBUTES, SHARE_RW, FILE_CREATE, FILE_NON_DIRECTORY_FILE, if hidden { ATTRIBUTE_HIDDEN } else { ATTRIBUTE_NORMAL })?;
        f.write_all(data)?;
        ident(&f)
    }

    /// The file `name` in the held folder deleted, only if it is still the very file `made`
    /// (RF6-1): one replaced since, or a link of that name, is refused and left.
    pub fn remove_if(&self, name: &str, made: &Ident) -> io::Result<()> {
        let dir = self.dir()?;
        self.before("remove", name);
        let f = open_in(dir, name, DELETE | READ_ATTRIBUTES | WRITE_ATTRIBUTES, SHARE_ALL, FILE_OPEN, 0, 0)?;
        let m = f.metadata()?;
        if m.file_type().is_symlink() {
            return Err(a_link(name));
        }
        if m.is_dir() || !ident(&f)?.same(made) {
            return Err(changed(name));
        }
        dispose(&f)
    }

    /// The file `name` in the held folder written whole: the bytes go to a new temp file of its
    /// own beside it, made and renamed into place through the held folder (RF6-1). `replacing`:
    /// the file VibeSync made there earlier, deleted first only if it is still that very file
    /// (one changed since is refused and left), and nothing put in its place meanwhile is
    /// replaced; None: whatever file is called `name` is replaced (never followed). Which file
    /// it now is.
    pub fn write(&self, name: &str, data: &[u8], replacing: Option<&Ident>) -> io::Result<Ident> {
        use std::io::Write;
        let dir = self.dir()?;
        let mut n = 0;
        let f = loop {
            let t = format!("{name}.{}-{n}.tmp", std::process::id());
            self.before("create", &t);
            match open_in(dir, &t, DELETE | WRITE_DATA | READ_ATTRIBUTES | WRITE_ATTRIBUTES, SHARE_RW, FILE_CREATE, FILE_NON_DIRECTORY_FILE, ATTRIBUTE_NORMAL) {
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists && n < 100 => n += 1,
                r => break r?,
            }
        };
        let placed = std::cell::Cell::new(false);
        let put = || -> io::Result<Ident> {
            (&f).write_all(data)?;
            if let Some(old) = replacing {
                match self.remove_if(name, old) {
                    Err(e) if e.kind() == io::ErrorKind::NotFound => {}
                    r => r?,
                }
            }
            self.before("rename", name);
            rename_to(&f, dir, name, replacing.is_none())?;
            placed.set(true);
            // Which file it is read AFTER the rename, by the same handle: on FAT and exFAT a file's
            // id names its entry's place and moves with the rename (measured: the next write's
            // `remove_if` then took the marker for another file and left it), on NTFS it is the same.
            ident(&f)
        };
        let r = put();
        // Only the temp file is ever disposed of: once renamed it IS the file at `name` (a failed
        // look at its id afterwards never deletes what was just put in place).
        if r.is_err() && !placed.get() {
            let _ = dispose(&f);
        }
        r
    }

    /// The folder `name` in the held folder deleted with everything in it, if it is still a real
    /// folder and the one listed (`listed`: its file id in the listing; 0, a listing without ids:
    /// not asked). Every entry is opened relative to the held folder it is in and never followed
    /// (a link inside goes itself, what it points at is never touched), and each folder is held,
    /// with no delete sharing, from when it is reached until it is empty and goes (RF6-1). A
    /// folder that changed or became a link since the listing is refused and left whole.
    pub fn remove_tree(&self, name: &str, listed: u64) -> io::Result<()> {
        use crate::plan::Kind;
        const GOES: u32 = HOLD | DELETE | WRITE_ATTRIBUTES;
        let dir = self.dir()?;
        self.before("remove", name);
        let top = open_in(dir, name, GOES, SHARE_RW, FILE_OPEN, 0, 0)?;
        let m = top.metadata()?;
        if m.file_type().is_symlink() {
            return Err(a_link(name));
        }
        if !m.is_dir() || (listed != 0 && crate::copy::stat_of(&top)?.id != listed) {
            return Err(changed(name));
        }
        // Depth first, without recursion (a tree as deep as a path can be long).
        let items = list_of(&top)?;
        let mut stack = vec![(top, items.into_iter())];
        while let Some((d, it)) = stack.last_mut() {
            let (parent, next) = (raw(d), it.next());
            match next {
                None => {
                    if let Some((d, _)) = stack.pop() {
                        dispose(&d)?;
                    }
                }
                Some(e) if e.kind == Kind::Dir => {
                    let f = open_in(parent, &e.name, GOES, SHARE_RW, FILE_OPEN, FILE_DIRECTORY_FILE, 0)?;
                    if f.metadata()?.file_type().is_symlink() {
                        dispose(&f)?; // a link made there meanwhile: only the link goes
                        continue;
                    }
                    let items = list_of(&f)?;
                    stack.push((f, items.into_iter()));
                }
                Some(e) => {
                    let f = open_in(parent, &e.name, DELETE | READ_ATTRIBUTES | WRITE_ATTRIBUTES, SHARE_ALL, FILE_OPEN, 0, 0)?;
                    dispose(&f)?;
                }
            }
        }
        Ok(())
    }

    /// The real folder `name` in the held folder made hidden (best effort; a link is left alone).
    pub fn hide(&self, name: &str) {
        let Ok(dir) = self.dir() else { return };
        if let Ok(f) = open_in(dir, name, READ_ATTRIBUTES | WRITE_ATTRIBUTES, SHARE_ALL, FILE_OPEN, FILE_DIRECTORY_FILE, 0)
            && let Ok(m) = f.metadata()
            && !m.file_type().is_symlink()
            && let Ok(a) = attributes(&f)
            && a & ATTRIBUTE_HIDDEN == 0
        {
            let _ = set_attributes(&f, a | ATTRIBUTE_HIDDEN);
        }
    }

    /// A temp file made as `name` in the held folder and held open while `CopyFileExW` fills it
    /// by path (which keeps the Mark of the Web and everything else a copy carries). Held with
    /// read access and no delete sharing: it cannot be deleted or renamed meanwhile, so its
    /// folder (never empty) cannot become a junction, and no folder above it up to the side can
    /// be renamed; the path, taken from the handle itself, leads to this file and nowhere else.
    /// `hint`: the path to use where the file system cannot say the handle's.
    pub fn temp(&self, name: &str, hint: PathBuf) -> io::Result<Temp> {
        let dir = self.dir()?;
        self.before("create", name);
        let f = open_in(dir, name, READ_DATA | READ_ATTRIBUTES | WRITE_ATTRIBUTES, SHARE_RW, FILE_CREATE, FILE_NON_DIRECTORY_FILE, ATTRIBUTE_NORMAL)?;
        let id = file_id(&f)?;
        let path = final_path(&f).unwrap_or(hint);
        Ok(Temp { file: Some(f), name: name.to_string(), path, id })
    }
}

/// The path Windows has for an open file (`\\?\C:\...` or `\\?\UNC\...`), links on the way to it
/// resolved.
fn final_path(f: &File) -> io::Result<PathBuf> {
    use std::os::windows::ffi::OsStringExt;
    use windows_sys::Win32::Storage::FileSystem::GetFinalPathNameByHandleW;
    let mut buf = vec![0u16; 1024];
    loop {
        // SAFETY: `buf` is as long as said.
        let n = unsafe { GetFinalPathNameByHandleW(raw(f), buf.as_mut_ptr(), buf.len() as u32, 0) } as usize;
        if n == 0 {
            return Err(io::Error::last_os_error());
        }
        if n < buf.len() {
            return Ok(PathBuf::from(std::ffi::OsString::from_wide(&buf[..n])));
        }
        buf = vec![0u16; n + 1];
    }
}

/// A copy's temp file while it is filled ([`Pinned::temp`]).
pub struct Temp {
    file: Option<File>,
    name: String,
    path: PathBuf,
    id: (u32, u64),
}

impl Temp {
    /// `src` copied over the held temp file. A second fill first sets its attributes back
    /// (`CopyFileExW` carried the source's, read-only perhaps, which would refuse it).
    pub fn fill(&self, dst: &Pinned, src: &Path, cancel: &std::sync::atomic::AtomicI32, progress: &dyn Fn(u64), again: bool) -> io::Result<()> {
        let f = self.file.as_ref().ok_or_else(|| io::Error::from_raw_os_error(6))?;
        if again {
            set_attributes(f, ATTRIBUTE_NORMAL)?;
        }
        dst.before("fill", &self.name);
        crate::copy::copy_over(src, &self.path, cancel, progress)
    }

    /// Its modified time stamped (FILETIME ticks).
    pub fn stamp(&self, ticks: u64) -> io::Result<()> {
        use windows_sys::Win32::Foundation::FILETIME;
        use windows_sys::Win32::Storage::FileSystem::SetFileTime;
        let f = self.file.as_ref().ok_or_else(|| io::Error::from_raw_os_error(6))?;
        let ft = FILETIME { dwLowDateTime: ticks as u32, dwHighDateTime: (ticks >> 32) as u32 };
        // SAFETY: a live handle with FILE_WRITE_ATTRIBUTES and a live FILETIME.
        if unsafe { SetFileTime(raw(f), std::ptr::null(), std::ptr::null(), &ft) } == 0 { Err(io::Error::last_os_error()) } else { Ok(()) }
    }

    /// Opened again with the right to move or delete it (the hold shares no delete, so it is
    /// let go first), through the held folder, and only if it is still the very file.
    fn reopen(&mut self, dst: &Pinned, access: u32) -> io::Result<File> {
        drop(self.file.take());
        let f = open_in(dst.dir()?, &self.name, access, SHARE_RW, FILE_OPEN, FILE_NON_DIRECTORY_FILE, 0)?;
        if file_id(&f)? != self.id {
            return Err(io::Error::other("the temp copy was replaced while it was made"));
        }
        Ok(f)
    }

    /// Renamed into place as `name` in the held folder it is in, never replacing. The handle
    /// of the placed file.
    pub fn place(&mut self, dst: &Pinned, name: &str) -> io::Result<File> {
        let f = self.reopen(dst, DELETE | READ_ATTRIBUTES)?;
        let dir = dst.dir()?;
        dst.before("rename", name);
        rename_handle(&f, dir, name)?;
        Ok(f)
    }

    /// Deleted (best effort), through the held folder.
    pub fn discard(mut self, dst: &Pinned) {
        if let Ok(f) = self.reopen(dst, DELETE | READ_ATTRIBUTES | WRITE_ATTRIBUTES) {
            dst.before("remove", &self.name);
            let _ = dispose(&f);
        }
    }
}

/// `from` moved to `to` within the side `root` (both side-relative), never replacing: each end's
/// folders held, none a link, and the rename made through their handles (RF5-3). The folders
/// of `to` are not made.
pub fn move_within(root: &Path, from: &str, to: &str) -> io::Result<()> {
    let a = pin(root, from, false)?;
    let b = pin(root, to, false)?;
    a.rename(leaf(from), &b, leaf(to)).map(drop)
}

/// The file `rel` in the side `root` deleted through its held folders (RF5-3).
pub fn remove_within(root: &Path, rel: &str) -> io::Result<()> {
    pin(root, rel, false)?.remove(leaf(rel), false)
}
