//! A pair: two folders kept the same, how, and what is left out. The model, its checks before
//! it is saved, its files (`pairs.json` in %APPDATA%, a folder per pair in %LOCALAPPDATA% with
//! its last-sync state, its last result and its lock), and the marker each side carries so a
//! state is never used against a folder that is not the one it was made with.

use crate::exclude::fold;
use crate::plan::{Compare, Mode, STORE_DIR, Side};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

/// How long old versions are kept, in the form's order (0: forever).
pub const KEEP_CHOICES: [u32; 4] = [7, 30, 90, 0];

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Pair {
    pub id: String,
    pub name: String,
    pub left: PathBuf,
    pub right: PathBuf,
    pub mode: Mode,
    pub compare: Compare,
    pub exclusions: Vec<String>,
    /// Days old versions are kept; 0 keeps them forever.
    pub keep_days: u32,
    pub compare_on_open: bool,
    pub created: i64,
}

impl Default for Pair {
    fn default() -> Self {
        Pair {
            id: String::new(),
            name: String::new(),
            left: PathBuf::new(),
            right: PathBuf::new(),
            mode: Mode::TwoWay,
            compare: Compare::Time,
            exclusions: crate::exclude::DEFAULTS.iter().map(|s| s.to_string()).collect(),
            keep_days: 30,
            compare_on_open: false,
            created: 0,
        }
    }
}

impl Pair {
    pub fn root(&self, side: Side) -> &Path {
        match side {
            Side::Left => &self.left,
            Side::Right => &self.right,
        }
    }
}

/// A short random id (pair folders and markers are named by it).
pub fn new_id() -> String {
    format!("{:012x}", crate::state::new_gen() & 0xffff_ffff_ffff)
}

/// An id of the app's own shape (`new_id`: 12 lower-case hex digits). Only such an id is ever
/// joined into a path (the pair's folder in the app's data, a side's marker name).
pub fn valid_id(id: &str) -> bool {
    id.len() == 12 && id.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

/// An id of another shape from pairs.json (hand-edited or tampered: `..\..\x` would put the
/// pair's folder outside the app's data, IN-VibeSync-1) becomes one of the app's own, the same
/// on every load (FNV-1a of what was there), so the pair stays one pair.
fn mended_id(id: &str) -> String {
    let h = id.bytes().fold(0xcbf2_9ce4_8422_2325u64, |h, b| (h ^ b as u64).wrapping_mul(0x0100_0000_01b3));
    format!("{:012x}", h & 0xffff_ffff_ffff)
}

/// The most a marker or `.owner` tag inside a side (a stick, a share: anyone's) is read: they
/// are a few hundred bytes; a larger one counts as damaged (IN-VibeSync-2).
pub const SMALL_MAX: u64 = 4096;

/// A small file of ours inside a side, at most SMALL_MAX bytes: larger is InvalidData (damaged).
pub fn read_small(p: &Path) -> std::io::Result<Vec<u8>> {
    use std::io::Read;
    let mut b = Vec::new();
    std::fs::File::open(p)?.take(SMALL_MAX + 1).read_to_end(&mut b)?;
    if b.len() as u64 > SMALL_MAX {
        return Err(std::io::Error::new(std::io::ErrorKind::InvalidData, "larger than a marker"));
    }
    Ok(b)
}

/// The name a pair gets from its folders: the left's name (`C:\Users\ted\Photos` -> "Photos"),
/// "Drive D" for a drive root.
pub fn default_name(left: &Path) -> String {
    match left.file_name().and_then(|n| n.to_str()) {
        Some(n) if !n.is_empty() => n.to_string(),
        _ => {
            let s = left.to_string_lossy();
            match s.chars().next() {
                Some(c) if s.len() <= 3 && c.is_ascii_alphabetic() => format!("Drive {}", c.to_ascii_uppercase()),
                _ => s.trim_end_matches('\\').rsplit('\\').next().filter(|x| !x.is_empty()).unwrap_or("Pair").to_string(),
            }
        }
    }
}

/// `inner` is `outer` or somewhere below it (letter case ignored, whole names only).
pub fn within(inner: &Path, outer: &Path) -> bool {
    let (i, o) = (fold(&inner.to_string_lossy()), fold(&outer.to_string_lossy()));
    let o = o.trim_end_matches('\\');
    i == o || i.starts_with(&format!("{o}\\"))
}

// ---------- checks before saving ----------

/// What the disk says about a folder. Looking can take the SMB timeout (~20 s) on a share that
/// does not answer, so the window asks on a worker and `check` itself never looks.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Found {
    Yes,
    /// The drive or share is not there.
    NotConnected,
    /// The drive is there, the folder is not.
    Missing,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Probe {
    pub left: Found,
    pub right: Found,
    /// Both paths lead to one folder (a junction, a share of a local folder): same volume, same
    /// file id.
    pub one_folder: bool,
    /// The side that is inside the other by another way to it (a junction, a subst or mapped
    /// drive), which `within` cannot see from the spellings.
    pub nested: Option<Side>,
}

pub fn look(path: &Path) -> Found {
    if crate::scan::is_dir(path) {
        Found::Yes
    } else if crate::scan::reachable(path) {
        Found::Missing
    } else {
        Found::NotConnected
    }
}

pub fn probe(left: &Path, right: &Path) -> Probe {
    let (l, r) = (look(left), look(right));
    let one_folder = l == Found::Yes
        && r == Found::Yes
        && match (ident(left), ident(right)) {
            (Some(a), Some(b)) => a.same(&b),
            _ => false,
        };
    let nested = if l == Found::Yes && r == Found::Yes && !one_folder { nested(left, right) } else { None };
    Probe { left: l, right: r, one_folder, nested }
}

/// Is one folder inside the other however it is spelled? Each path is resolved first
/// (junctions, symbolic links, subst drives), then the folders above it are matched against the
/// other by volume and file id (which also sees `\\localhost\c$\...` as `C:\...`). Some(side):
/// that side is below the other (two paths to one folder are `Probe::one_folder`). Touches the
/// disk: call it on a worker.
pub fn nested(left: &Path, right: &Path) -> Option<Side> {
    let inside = |inner: &Path, outer: &Path| {
        let Some(o) = ident(outer) else { return false };
        let real = std::fs::canonicalize(crate::scan::long(inner)).unwrap_or_else(|_| inner.to_path_buf());
        real.ancestors().skip(1).any(|a| ident(a).is_some_and(|x| x.same(&o)))
    };
    if inside(right, left) {
        Some(Side::Right)
    } else if inside(left, right) {
        Some(Side::Left)
    } else {
        None
    }
}

fn ident(p: &Path) -> Option<crate::copy::Identity> {
    crate::copy::identity(&crate::scan::long(p)).ok()
}

/// What a pair whose two paths lead to one folder is told.
pub const ONE_FOLDER: &str = "These two paths lead to the same folder (one is a link to the other).";

/// What a pair whose one folder is inside the other is told.
pub fn nested_error(inner: Side) -> String {
    let (i, o) = if inner == Side::Right { ("right", "left") } else { ("left", "right") };
    format!("The {i} folder is inside the {o} one (by a link or another path to it): a sync would copy it into itself.")
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Check {
    pub errors: Vec<String>,
}

impl Check {
    pub fn ok(&self) -> bool {
        self.errors.is_empty()
    }
}

/// Everything that can be told before Save. `probe`: the folders as found on disk, None while
/// that is not known yet (nothing about them is said then; the caller treats the pair as not
/// ready). Never touches the disk itself.
pub fn check(p: &Pair, others: &[Pair], probe: Option<&Probe>) -> Check {
    let mut c = Check::default();
    if p.left.as_os_str().is_empty() {
        c.errors.push("Choose the left folder.".into());
    }
    if p.right.as_os_str().is_empty() {
        c.errors.push("Choose the right folder.".into());
    }
    if !c.errors.is_empty() {
        return c;
    }
    if within(&p.left, &p.right) && within(&p.right, &p.left) {
        c.errors.push("The two folders are the same folder.".into());
        return c;
    }
    if within(&p.right, &p.left) {
        c.errors.push("The right folder is inside the left one: a sync would copy it into itself.".into());
        return c;
    }
    if within(&p.left, &p.right) {
        c.errors.push("The left folder is inside the right one: a sync would copy it into itself.".into());
        return c;
    }
    let name = p.name.trim();
    if name.is_empty() {
        c.errors.push("Give the pair a name.".into());
    }
    for o in others.iter().filter(|o| o.id != p.id) {
        let same = |a: &Path, b: &Path| within(a, b) && within(b, a);
        if (same(&o.left, &p.left) && same(&o.right, &p.right)) || (same(&o.left, &p.right) && same(&o.right, &p.left)) {
            c.errors.push(format!("{} already syncs these two folders.", o.name));
        }
        if !name.is_empty() && fold(o.name.trim()) == fold(name) {
            c.errors.push(format!("Another pair is called {name}."));
        }
    }
    let Some(pr) = probe else { return c };
    if pr.one_folder {
        c.errors.push(ONE_FOLDER.into());
        return c;
    }
    if let Some(side) = pr.nested {
        c.errors.push(nested_error(side));
        return c;
    }
    for (found, path) in [(pr.left, &p.left), (pr.right, &p.right)] {
        match found {
            Found::Yes => {}
            Found::Missing => c.errors.push(format!("Cannot find the folder {}.", path.display())),
            Found::NotConnected => c.errors.push(format!("{} is not connected right now.", crate::scan::root_of(path).display())),
        }
    }
    c
}

// ---------- markers ----------

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Marker {
    pub pair: String,
    pub side: String,
    pub created: i64,
    /// The generation of the state this side was last synced to (0: none, or a sync under way).
    #[serde(default)]
    pub generation: u64,
    /// The sync under way that zeroed it: only that sync stamps it afterwards (a drive swapped
    /// in mid-sync is not the folder it zeroed).
    #[serde(default)]
    pub nonce: u64,
}

fn read_marker(root: &Path, id: &str) -> Option<Marker> {
    let b = read_small(&crate::scan::long(&marker_path(root, id))).ok()?;
    serde_json::from_slice(&b).ok()
}

/// Is this the very folder a sync under way (`nonce`) zeroed?
pub fn marker_is_ours(root: &Path, id: &str, side: Side, nonce: u64) -> bool {
    read_marker(root, id).is_some_and(|m| m.pair == id && m.side == side_name(side) && m.generation == 0 && m.nonce == nonce)
}

/// The marker file's bytes as they are (None: none), to put back.
pub fn marker_bytes(root: &Path, id: &str) -> Option<Vec<u8>> {
    // One too large is damaged: nothing to put back (no marker reads the same).
    read_small(&crate::scan::long(&marker_path(root, id))).ok()
}

/// The marker this sync wrote (`ours`) put back as it was before it (`bytes`; None: there was
/// none), through the held `.vibesync` (RF6-1): only while it is still the very file this sync
/// wrote. One replaced since, or a link at `.vibesync` or `versions`, is refused and left (a
/// [`crate::held::Refused`] error); `.vibesync` gone: nothing to put back.
pub fn restore_marker(root: &Path, id: &str, bytes: Option<&[u8]>, ours: &crate::held::Ident) -> std::io::Result<()> {
    let s = crate::held::pin_in(root, STORE_DIR)?;
    s.real_or_absent("versions")?;
    let name = marker_name(id);
    match bytes {
        Some(b) => s.write(&name, b, Some(ours)).map(drop),
        None => s.remove_if(&name, ours),
    }
}

fn marker_name(id: &str) -> String {
    format!("pair-{id}.json")
}

fn side_name(s: Side) -> &'static str {
    match s {
        Side::Left => "left",
        Side::Right => "right",
    }
}

pub fn marker_path(root: &Path, id: &str) -> PathBuf {
    root.join(STORE_DIR).join(marker_name(id))
}

/// Is this folder the pair's side as it was at the sync that wrote `generation`'s state? (A
/// swapped USB stick, a folder or stick from before another sync, a restore from a backup, a
/// pair whose sides were swapped: no. Each sync stamps both sides with its state's generation.)
pub fn marker_ok(root: &Path, id: &str, side: Side, generation: u64) -> bool {
    read_marker(root, id).is_some_and(|m| m.pair == id && m.side == side_name(side) && m.generation == generation && generation != 0)
}

/// `marker_ok`, telling "no marker, or not this sync's" (Ok(false)) from a marker that is there
/// but cannot be read right now (Err): unknown, never taken for "missing" (sweep 2, C23).
pub fn marker_matches(root: &Path, id: &str, side: Side, generation: u64) -> std::io::Result<bool> {
    match read_small(&crate::scan::long(&marker_path(root, id))) {
        Ok(b) => Ok(serde_json::from_slice::<Marker>(&b).is_ok_and(|m| m.pair == id && m.side == side_name(side) && m.generation == generation && generation != 0)),
        // Not there, or too large to be one (damaged): not this sync's.
        Err(e) if matches!(e.kind(), std::io::ErrorKind::NotFound | std::io::ErrorKind::InvalidData) => Ok(false),
        Err(e) => Err(e),
    }
}

/// The side's marker written whole, in our folder (made if need be, hidden; never the side
/// itself: a side that went away is not made again as an empty skeleton). Made and renamed into
/// place through the held `.vibesync` (RF6-1); a link at `.vibesync` or `versions` is refused.
/// `replacing`: the marker this sync wrote earlier, replaced only while it is still that very
/// file (else refused and left); None: whatever marker is there is replaced. Which file it is.
pub fn write_marker(root: &Path, id: &str, side: Side, generation: u64, nonce: u64, now: i64, replacing: Option<&crate::held::Ident>) -> std::io::Result<crate::held::Ident> {
    let name = marker_name(id);
    let s = crate::held::pin_parents(root, &format!("{STORE_DIR}\\{name}"))?;
    s.real_or_absent("versions")?;
    crate::versions::hide_store(root);
    let m = Marker { pair: id.into(), side: side_name(side).into(), created: now, generation, nonce };
    s.write(&name, &serde_json::to_vec_pretty(&m).unwrap(), replacing)
}

// ---------- the pair's own folder ----------

pub fn pair_dir(local: &Path, id: &str) -> PathBuf {
    local.join("pairs").join(id)
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Outcome {
    #[default]
    Ok,
    /// Done, but some files could not be synced.
    Warnings,
    Failed,
    Cancelled,
}

/// The last sync's result, for the list of pairs.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Last {
    /// Unix seconds.
    pub when: i64,
    pub outcome: Outcome,
    pub line: String,
}

pub fn load_last(dir: &Path) -> Option<Last> {
    read_last(dir).ok().flatten()
}

/// The last result as the prefs rules read it (sweep 2, C43): Ok(None) when there is none yet,
/// Err when it is there but cannot be read right now (unknown, never "never synced"); a damaged
/// one is kept aside as last.json.broken (none from then on: the next sync writes a new one).
pub fn read_last(dir: &Path) -> std::io::Result<Option<Last>> {
    let path = dir.join("last.json");
    let b = match std::fs::read(&path) {
        Ok(b) => b,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e),
    };
    match serde_json::from_slice(&b) {
        Ok(l) => Ok(Some(l)),
        Err(_) => {
            let _ = std::fs::rename(&path, crate::prefs::broken_path(&path));
            Ok(None)
        }
    }
}

pub fn save_last(dir: &Path, l: &Last) -> std::io::Result<()> {
    crate::prefs::write_atomic(&dir.join("last.json"), &serde_json::to_vec_pretty(l).unwrap())
}

/// One sync per pair at a time, across instances: a lock file in the pair's folder, held open
/// with no sharing and gone when closed (also when the process dies).
pub struct Lock(windows_sys::Win32::Foundation::HANDLE);

unsafe impl Send for Lock {}

impl Drop for Lock {
    fn drop(&mut self) {
        unsafe { windows_sys::Win32::Foundation::CloseHandle(self.0) };
    }
}

pub fn lock(dir: &Path) -> Result<Lock, String> {
    try_lock(dir).map_err(|(_, why)| why)
}

/// `lock`, also saying whether it was refused because another VibeSync holds it (true) or for
/// another reason (false), for `run::Refused` (the sentence is the same).
pub fn try_lock(dir: &Path) -> Result<Lock, (bool, String)> {
    use windows_sys::Win32::Foundation::{GENERIC_READ, GENERIC_WRITE, INVALID_HANDLE_VALUE};
    use windows_sys::Win32::Storage::FileSystem::{CreateFileW, FILE_ATTRIBUTE_NORMAL, FILE_FLAG_DELETE_ON_CLOSE, OPEN_ALWAYS};
    std::fs::create_dir_all(dir).map_err(|e| (false, format!("Cannot use {}: {}.", dir.display(), crate::copy::describe(&e))))?;
    let w = crate::host::wide_path(&dir.join("lock"));
    let h = unsafe { CreateFileW(w.as_ptr(), GENERIC_READ | GENERIC_WRITE, 0, std::ptr::null(), OPEN_ALWAYS, FILE_ATTRIBUTE_NORMAL | FILE_FLAG_DELETE_ON_CLOSE, std::ptr::null_mut()) };
    if h == INVALID_HANDLE_VALUE {
        let e = std::io::Error::last_os_error();
        return Err(if crate::copy::is_locked(&e) { (true, "This pair is being synced in another VibeSync window.".into()) } else { (false, format!("Cannot lock the pair: {}.", crate::copy::describe(&e))) });
    }
    Ok(Lock(h))
}

// ---------- pairs.json ----------

/// pairs.json: the list, whole or not at all. A file that cannot be understood is kept aside
/// (pairs.json.broken) rather than silently replaced by an empty list; one that is there but
/// cannot be read right now (another program holds it) is never saved over.
pub struct Pairs {
    path: PathBuf,
    unreadable: std::cell::Cell<bool>,
}

impl Pairs {
    pub fn new(path: PathBuf) -> Pairs {
        Pairs { path, unreadable: Default::default() }
    }

    /// The pairs, and a line for the user when the file was damaged (kept aside). An error: the
    /// file is there but could not be read in `tries` tries 100 ms apart; until a load succeeds,
    /// `save` refuses.
    pub fn load(&self, tries: u32) -> std::io::Result<(Vec<Pair>, Option<String>)> {
        let mut left = tries.max(1);
        let bytes = loop {
            match std::fs::read(&self.path) {
                Ok(b) => break b,
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                    self.unreadable.set(false);
                    return Ok((Vec::new(), None));
                }
                Err(e) => {
                    left -= 1;
                    if left == 0 {
                        self.unreadable.set(true);
                        return Err(e);
                    }
                    std::thread::sleep(std::time::Duration::from_millis(100));
                }
            }
        };
        self.unreadable.set(false);
        match std::str::from_utf8(&bytes).ok().and_then(|t| serde_json::from_str::<Vec<Pair>>(t).ok()) {
            Some(v) => Ok((v.into_iter().map(Self::tidy).collect(), None)),
            None => {
                let keep = self.path.with_extension("json.broken");
                let _ = std::fs::remove_file(&keep);
                let _ = std::fs::rename(&self.path, &keep);
                Ok((Vec::new(), Some(format!("The list of pairs could not be read; it was kept as {}.", keep.display()))))
            }
        }
    }

    /// The list on disk as it is now, for a change to land on: None when there is none (or it
    /// was damaged: kept aside, the line says so) and the caller's own list is the base.
    pub fn load_existing(&self, tries: u32) -> std::io::Result<(Option<Vec<Pair>>, Option<String>)> {
        if !self.path.exists() {
            // Not there: nothing to merge with (and nothing a save could wipe).
            self.unreadable.set(false);
            return Ok((None, None));
        }
        let (v, warn) = self.load(tries)?;
        Ok(if warn.is_some() { (None, warn) } else { (Some(v), None) })
    }

    pub fn unreadable(&self) -> bool {
        self.unreadable.get()
    }

    fn tidy(mut p: Pair) -> Pair {
        if p.id.is_empty() {
            p.id = new_id();
        } else if !valid_id(&p.id) {
            p.id = mended_id(&p.id);
        }
        if !KEEP_CHOICES.contains(&p.keep_days) {
            p.keep_days = 30;
        }
        p
    }

    pub fn save(&self, pairs: &[Pair]) -> std::io::Result<()> {
        if self.unreadable.get() {
            return Err(std::io::Error::other("the list of pairs on disk could not be read, so nothing is saved over it"));
        }
        crate::prefs::write_atomic(&self.path, &serde_json::to_vec_pretty(pairs).unwrap())
    }
}
