//! A pair: two folders kept the same, how, and what is left out. The model, its checks before
//! it is saved, its files (`pairs.json` in %APPDATA%, a folder per pair in %LOCALAPPDATA% with
//! its last-sync state, its last result and its lock), and the marker each side carries so a
//! state is never used against a folder that is not the one it was made with.

use crate::exclude::fold;
use crate::plan::{Compare, Mode, STORE_DIR, Side};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, MutexGuard};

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
    /// When this pair's sync was last forgotten on purpose (its folders changed in the pair
    /// dialog or by `edit-pair`): unix seconds, 0 never. A marker written before then is no
    /// memory of a sync.
    pub forgotten: i64,
    /// The generation of the last-sync state that was forgotten then (0: none): a marker of that
    /// generation is the old sync's, whatever second it was written in.
    pub forgotten_gen: u64,
    /// The PC a portable copy saved this pair on (`portable::machine_id`), empty when an
    /// installed copy saved it. A one-way pair from another PC is said to be from there until it
    /// is synced on this one, which makes it this PC's.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub machine: String,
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
            forgotten: 0,
            forgotten_gen: 0,
            machine: String::new(),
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

    /// The sync settings bound to a plan, apart from the folders (the window ignores their case).
    pub(crate) fn same_sync_settings(&self, other: &Pair) -> bool {
        self.mode == other.mode && self.compare == other.compare && self.exclusions == other.exclusions && self.keep_days == other.keep_days
    }

    /// The pair as pairs.json keeps it: a side on a portable copy's own drive (`drive`) as
    /// `?:\...`, so it follows the stick to another letter; every other side as typed.
    pub fn kept(&self, drive: Option<char>) -> Pair {
        let mut p = self.clone();
        p.left = PathBuf::from(kept_folder(&p.left, drive));
        p.right = PathBuf::from(kept_folder(&p.right, drive));
        p
    }

    /// The pair as read from pairs.json: a side kept as `?:\...` on the drive the copy is on now
    /// (left as kept when the copy has no drive letter: it is then not found, and said so).
    pub fn resolved(mut self, drive: Option<char>) -> Pair {
        for root in [&mut self.left, &mut self.right] {
            if let Some(path) = root.to_str().and_then(|k| crate::portable::resolve_root(k, drive)) {
                *root = path;
            }
        }
        self
    }

    /// A one-way pair a portable copy saved on another PC (`machine`, this PC's id `here`): its
    /// folders were chosen there, and a fixed-disk folder such as `C:\Users\...` is another folder
    /// here, which a mirror would copy over the right.
    pub fn from_another_pc(&self, here: Option<&str>) -> bool {
        self.mode != Mode::TwoWay && !self.machine.is_empty() && here.is_some_and(|h| h != self.machine)
    }
}

/// A folder as pairs.json and a pair's sync record keep it (`portable::keep_root`); a path that
/// is not Unicode as it is.
pub fn kept_folder(folder: &Path, drive: Option<char>) -> String {
    match folder.to_str() {
        Some(s) => crate::portable::keep_root(s, drive),
        None => folder.to_string_lossy().into_owned(),
    }
}

/// What the pair checks need from where this copy keeps its files.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Place {
    /// VibeSync's own data folders, in both places a copy can keep them (installed and portable):
    /// no side may be one, hold one or be inside one.
    pub own: Vec<PathBuf>,
    /// A portable copy's drive letter: a side on it is kept as `?:\...` (`Pair::kept`).
    pub drive: Option<char>,
    /// This PC's id (`portable::machine_id`): a one-way pair saved on another PC is said to be
    /// from there (`Pair::from_another_pc`).
    pub machine: Option<String>,
    /// A portable copy that writes nothing (its folder cannot be written, or a link is where its
    /// data goes): a damaged sync record or last result is left where it is, never kept aside.
    pub read_only: bool,
}

/// The note a one-way pair from another PC gets (`Pair::from_another_pc`) before it syncs.
pub const FROM_ANOTHER_PC: &str = "This pair was made on another PC: its folders may not be the ones you mean on this one. Check the preview before you sync; once synced here, it is this PC's.";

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
/// pair's folder outside the app's data) becomes one of the app's own, the same
/// on every load (FNV-1a of what was there), so the pair stays one pair.
fn mended_id(id: &str) -> String {
    let h = id.bytes().fold(0xcbf2_9ce4_8422_2325u64, |h, b| (h ^ b as u64).wrapping_mul(0x0100_0000_01b3));
    format!("{:012x}", h & 0xffff_ffff_ffff)
}

/// The most a marker or `.owner` tag inside a side (a stick, a share: anyone's) is read: they
/// are a few hundred bytes; a larger one counts as damaged.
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
    /// Each side's real folder (links and subst drives followed) when it is one a pair may not
    /// use (`Off`), which the spelling alone may not show.
    pub off: [Option<Kept>; 2],
}

// ---------- folders a pair may never sync ----------

/// Why a folder may not be a side of a pair.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kept {
    /// The root of the drive Windows is on.
    SystemRoot,
    /// The user profile folder, or a folder above it.
    Profile,
    /// Windows or Program Files, or inside them.
    System,
    /// VibeSync's own data: that folder, one that holds it, or one inside it.
    OwnData,
}

impl Kept {
    /// The problem, said plainly (`w`: "left" or "right").
    fn what(self, w: &str) -> String {
        match self {
            Kept::SystemRoot => format!("The {w} folder is the whole Windows drive."),
            Kept::Profile => format!("The {w} folder is your user folder or a folder above it."),
            Kept::System => format!("The {w} folder is in Windows or Program Files."),
            Kept::OwnData => format!("The {w} folder is VibeSync's own data folder, holds it or is inside it."),
        }
    }

    /// Why a new pair cannot be saved with it, and what to do instead.
    pub fn refusal(self, side: Side) -> String {
        let advice = match self {
            Kept::SystemRoot => "A sync there would reach Windows' own files. Choose a folder on that drive instead.",
            Kept::Profile => "It holds Windows' settings for your account. Choose a folder inside it instead, such as Documents or Pictures.",
            Kept::System => "Those hold Windows and your programs. Choose another folder.",
            Kept::OwnData => "A sync there would change VibeSync's own files. Choose another folder.",
        };
        format!("{} {advice}", self.what(side_name(side)))
    }

    /// What a pair saved before such folders were refused is told: it still syncs.
    pub fn warning(self, side: Side) -> String {
        format!("{} This pair was saved before VibeSync refused such folders. It still syncs, but another folder is safer.", self.what(side_name(side)))
    }
}

/// The folders a pair may never use, as Windows names them (known folders, never environment
/// variables, which any program running as the person can change), and VibeSync's own data
/// folders. Other drive roots stay allowed.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Off {
    /// The root of the drive Windows is on (`C:\`).
    pub system_root: Option<PathBuf>,
    /// The user profile folder: it and everything above it.
    pub profile: Option<PathBuf>,
    /// Windows and Program Files: they and everything inside them.
    pub system: Vec<PathBuf>,
    /// VibeSync's own data folders: they, what holds them and what is inside them.
    pub own: Vec<PathBuf>,
}

impl Off {
    /// This PC's folders (known folders, not verified, so a redirected one is never contacted)
    /// and the app's own data folders `own`.
    pub fn for_this_pc(own: Vec<PathBuf>) -> Off {
        use windows_sys::Win32::UI::Shell::{FOLDERID_Profile, FOLDERID_ProgramFiles, FOLDERID_ProgramFilesX64, FOLDERID_ProgramFilesX86, FOLDERID_Windows};
        let known = crate::host::known_folder_unverified;
        let windows = known(&FOLDERID_Windows);
        let system_root = windows.as_deref().map(|w| crate::scan::root_of(&plain(w)));
        let system = [FOLDERID_Windows, FOLDERID_ProgramFiles, FOLDERID_ProgramFilesX86, FOLDERID_ProgramFilesX64].iter().filter_map(known).collect();
        Off { system_root, profile: known(&FOLDERID_Profile), system, own }
    }

    /// Why `folder` may not be a side (by its text, letter case ignored); None when it may.
    pub fn kept(&self, folder: &Path) -> Option<Kept> {
        let f = plain(folder);
        if f.as_os_str().is_empty() {
            return None;
        }
        let same = |a: &Path, b: &Path| within(a, b) && within(b, a);
        if self.system_root.as_deref().is_some_and(|r| same(&f, &plain(r))) {
            return Some(Kept::SystemRoot);
        }
        if self.profile.as_deref().is_some_and(|p| within(&plain(p), &f)) {
            return Some(Kept::Profile);
        }
        if self.system.iter().any(|s| within(&f, &plain(s))) {
            return Some(Kept::System);
        }
        if self.own.iter().any(|o| within(&f, &plain(o)) || within(&plain(o), &f)) {
            return Some(Kept::OwnData);
        }
        None
    }
}

/// A path without the verbatim prefix (`\\?\C:\x` -> `C:\x`, `\\?\UNC\s\x` -> `\\s\x`) and
/// without a trailing backslash past a drive root, for comparing by text.
fn plain(p: &Path) -> PathBuf {
    let s = p.to_string_lossy();
    let s = if let Some(rest) = s.strip_prefix(r"\\?\UNC\") {
        format!(r"\\{rest}")
    } else if let Some(rest) = s.strip_prefix(r"\\?\") {
        rest.to_string()
    } else {
        s.into_owned()
    };
    let t = s.trim_end_matches('\\');
    PathBuf::from(if t.len() == 2 && t.ends_with(':') { format!("{t}\\") } else { t.to_string() })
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

/// Look at both folders; `off`: the folders a pair may not use, matched against where each side
/// really is (links and subst drives followed).
pub fn probe(left: &Path, right: &Path, off: &Off) -> Probe {
    let (l, r) = (look(left), look(right));
    let one_folder = l == Found::Yes
        && r == Found::Yes
        && match (ident(left), ident(right)) {
            (Some(a), Some(b)) => a.same(&b),
            _ => false,
        };
    let nested = if l == Found::Yes && r == Found::Yes && !one_folder { nested(left, right) } else { None };
    let real_off = |found: Found, p: &Path| (found == Found::Yes).then(|| std::fs::canonicalize(crate::scan::long(p)).ok()).flatten().and_then(|real| off.kept(&real));
    Probe { left: l, right: r, one_folder, nested, off: [real_off(l, left), real_off(r, right)] }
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
    /// Said, but Save stays possible: a saved pair's folder that a new pair could not use.
    pub warnings: Vec<String>,
    /// The first folder refused as one a pair may not use (its words are in `errors`).
    pub kept: Option<Kept>,
}

impl Check {
    pub fn ok(&self) -> bool {
        self.errors.is_empty()
    }
}

/// Everything that can be told before Save. `probe`: the folders as found on disk, None while
/// that is not known yet (nothing about them is said then; the caller treats the pair as not
/// ready). `off`: the folders a pair may not use; a pair already saved with the same folders
/// (same id) is only warned, so it still opens, saves and syncs. Never touches the disk itself.
pub fn check(p: &Pair, others: &[Pair], probe: Option<&Probe>, off: &Off) -> Check {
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
    let same = |a: &Path, b: &Path| within(a, b) && within(b, a);
    let saved = others.iter().any(|o| o.id == p.id && same(&o.left, &p.left) && same(&o.right, &p.right));
    for (i, side) in [Side::Left, Side::Right].into_iter().enumerate() {
        if let Some(k) = off.kept(p.root(side)).or_else(|| probe.and_then(|pr| pr.off[i])) {
            if saved {
                c.warnings.push(k.warning(side));
            } else {
                c.errors.push(k.refusal(side));
                c.kept = c.kept.or(Some(k));
            }
        }
    }
    let name = p.name.trim();
    if name.is_empty() {
        c.errors.push("Give the pair a name.".into());
    }
    for o in others.iter().filter(|o| o.id != p.id) {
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
/// none), through the held `.vibesync`: only while it is still the very file this sync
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
/// but cannot be read right now (Err): unknown, never taken for "missing".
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
/// place through the held `.vibesync`; a link at `.vibesync` or `versions` is refused.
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
    /// The two folders the sync was of, as the state keeps them (`kept_folder`); empty in a result
    /// 0.2.5 wrote, which did not say.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub left: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub right: String,
}

impl Last {
    /// The result of a sync of `p`'s folders as they are now (`drive`: a portable copy's drive).
    pub fn of(p: &Pair, drive: Option<char>, when: i64, outcome: Outcome, line: String) -> Last {
        Last { when, outcome, line, left: kept_folder(&p.left, drive), right: kept_folder(&p.right, drive) }
    }

    /// Whether this result is a memory of the pair as it is now. One that names its folders counts
    /// only when they are the pair's (`drive`: a portable copy's drive, as for `State::is_of`),
    /// whatever the times say: a window that still had the old folders may have synced them after
    /// the edit. Then, and for a result that does not name them (0.2.5's), one from a sync that
    /// started before the pair's sync was forgotten on purpose (`Pair::forgotten`: its folders
    /// changed) counts only when the pair's state on disk is of its current folders
    /// (`state_is_of_these`, asked only then: `state_is_of`). Otherwise it is the old folders'
    /// result, on disk only because taking it away waits for the change's save or failed, or
    /// written by a sync of the old folders that ended after the edit, and counts as gone. A sync
    /// of the new folders saves a state of them, so its result counts whatever the clocks of the
    /// PCs that edited and synced said: the edit's second comes from one PC's clock, the sync's
    /// from another's.
    pub fn is_of(&self, p: &Pair, drive: Option<char>, state_is_of_these: impl FnOnce() -> bool) -> bool {
        if !(self.left.is_empty() && self.right.is_empty()) && !(same_folder(&self.left, &p.left, drive) && same_folder(&self.right, &p.right, drive)) {
            return false;
        }
        p.forgotten == 0 || self.when >= p.forgotten || state_is_of_these()
    }
}

/// Whether `kept` (a folder as `kept_folder` keeps it) is `folder`, letter case aside, a `?:\...`
/// on `drive` now: as the state compares its folders.
fn same_folder(kept: &str, folder: &Path, drive: Option<char>) -> bool {
    let at = crate::portable::resolve_root(kept, drive).map(|p| p.to_string_lossy().into_owned()).unwrap_or_else(|| kept.to_string());
    fold(&at) == fold(&folder.to_string_lossy())
}

/// Whether the pair's state on disk (in its data folder `data`) is of its current folders, by its
/// header alone (`State::is_of`; `drive`: a portable copy's drive). None, or one that cannot be
/// read, is not.
pub fn state_is_of(p: &Pair, data: &Path, drive: Option<char>) -> bool {
    matches!(crate::state::header_on_disk(&crate::state::path(data)), Ok(Some(s)) if s.is_of(&p.id, &p.left, &p.right, drive))
}

pub fn load_last(dir: &Path) -> Option<Last> {
    read_last(dir).ok().flatten()
}

/// The last result as the prefs rules read it: Ok(None) when there is none yet,
/// Err when it is there but cannot be read right now (unknown, never "never synced"); a damaged
/// one is kept aside as last.json.broken (none from then on: the next sync writes a new one).
pub fn read_last(dir: &Path) -> std::io::Result<Option<Last>> {
    read_last_with(dir, true)
}

/// `read_last`, saying whether a damaged file is kept aside (`keep_aside`) or left exactly where
/// it is: a copy that writes nothing (a read-only portable one) renames nothing either.
pub fn read_last_with(dir: &Path, keep_aside: bool) -> std::io::Result<Option<Last>> {
    let path = dir.join("last.json");
    let b = match std::fs::read(&path) {
        Ok(b) => b,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e),
    };
    match serde_json::from_slice(&b) {
        Ok(l) => Ok(Some(l)),
        Err(_) => {
            if keep_aside {
                let _ = std::fs::rename(&path, crate::prefs::broken_path(&path));
            }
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
    use windows_sys::Win32::Storage::FileSystem::{BY_HANDLE_FILE_INFORMATION, CreateFileW, FILE_ATTRIBUTE_NORMAL, FILE_ATTRIBUTE_REPARSE_POINT, FILE_FLAG_DELETE_ON_CLOSE, FILE_FLAG_OPEN_REPARSE_POINT, GetFileInformationByHandle, OPEN_ALWAYS};
    std::fs::create_dir_all(dir).map_err(|e| (false, format!("Cannot use {}: {}.", dir.display(), crate::copy::describe(&e))))?;
    let w = crate::host::wide_path(&dir.join("lock"));
    // Opened as itself: a link planted at `lock` is the thing opened and deleted
    // when the handle closes, never what it leads to; it refuses the lock.
    let h = unsafe { CreateFileW(w.as_ptr(), GENERIC_READ | GENERIC_WRITE, 0, std::ptr::null(), OPEN_ALWAYS, FILE_ATTRIBUTE_NORMAL | FILE_FLAG_DELETE_ON_CLOSE | FILE_FLAG_OPEN_REPARSE_POINT, std::ptr::null_mut()) };
    if h == INVALID_HANDLE_VALUE {
        let e = std::io::Error::last_os_error();
        return Err(if crate::copy::is_locked(&e) { (true, "This pair is being synced in another VibeSync window.".into()) } else { (false, format!("Cannot lock the pair: {}.", crate::copy::describe(&e))) });
    }
    let lock = Lock(h);
    let mut info: BY_HANDLE_FILE_INFORMATION = unsafe { std::mem::zeroed() };
    if unsafe { GetFileInformationByHandle(h, &mut info) } == 0 || info.dwFileAttributes & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
        return Err((false, "Cannot lock the pair: a link is where its lock goes.".into()));
    }
    Ok(lock)
}

/// A lock file nobody holds, taken away. A sync's lock goes when its handle closes, also when the
/// process dies; only a power cut leaves the file behind, and from then on the pair would read as
/// being synced (the command line's `busy`) until something opened it. If `lock` is in the pair's
/// folder it is opened as itself with no sharing and deleted as that handle closes; one a running
/// sync holds refuses the open and stays as it is. Nothing is made: no folder, no file. The
/// window's compare calls it, so a pair with nothing to sync is freed too.
pub fn clear_stale_lock(dir: &Path) {
    use windows_sys::Win32::Foundation::{CloseHandle, GENERIC_READ, GENERIC_WRITE, INVALID_HANDLE_VALUE};
    use windows_sys::Win32::Storage::FileSystem::{CreateFileW, FILE_ATTRIBUTE_NORMAL, FILE_FLAG_DELETE_ON_CLOSE, FILE_FLAG_OPEN_REPARSE_POINT, OPEN_EXISTING};
    // Seen in a listing first: no handle is opened on a folder that holds no lock, so a sync that
    // starts right now in another VibeSync is not refused by this look.
    let there = std::fs::read_dir(dir).is_ok_and(|rd| rd.flatten().any(|e| e.file_name().to_string_lossy().eq_ignore_ascii_case("lock")));
    if !there {
        return;
    }
    let w = crate::host::wide_path(&dir.join("lock"));
    // SAFETY: a NUL-ended path alive for the call; only a file that is there is opened, as itself
    // (a link planted at the name is what goes, never what it leads to); the handle is closed once,
    // right below.
    unsafe {
        let h = CreateFileW(w.as_ptr(), GENERIC_READ | GENERIC_WRITE, 0, std::ptr::null(), OPEN_EXISTING, FILE_ATTRIBUTE_NORMAL | FILE_FLAG_DELETE_ON_CLOSE | FILE_FLAG_OPEN_REPARSE_POINT, std::ptr::null_mut());
        if h != INVALID_HANDLE_VALUE {
            CloseHandle(h);
        }
    }
}

// ---------- pairs.json ----------

/// One change of the window's to the list of pairs, kept until it is in the file and put onto
/// the list as read right before each save (so another VibeSync's pairs stay). Each can be put
/// on again and again with the same result: a save that failed tries it once more.
#[derive(Clone, Debug, PartialEq)]
pub enum Change {
    /// This pair, in the place of the one with its id, or added at the end when there is none.
    Put(Pair),
    /// The pair with this id goes; once that is saved its own folder (`data`: its last-sync
    /// state, last result and lock) goes too.
    Remove { id: String, data: PathBuf },
    /// A pair whose folders changed: once the change before it is saved, its last sync (the
    /// state and last result in `data`) goes, while the state there is still the one forgotten
    /// (`generation`): a sync of the new folders since then keeps its own. The list stays as it is.
    Forget { data: PathBuf, generation: u64 },
}

impl Change {
    pub fn apply(&self, list: &mut Vec<Pair>) {
        match self {
            Change::Put(p) => match list.iter_mut().find(|x| x.id == p.id) {
                Some(slot) => *slot = p.clone(),
                None => list.push(p.clone()),
            },
            Change::Remove { id, .. } => list.retain(|p| &p.id != id),
            Change::Forget { .. } => {}
        }
    }
}

/// What a save of the staged changes came to (`Pairs::flush`).
#[derive(Debug)]
pub enum Flushed {
    /// Nothing was waiting, or the store is stopped: nothing written.
    Nothing,
    /// Written: the list as it is in the file now, how many of the staged changes (the oldest)
    /// it took, and a line for the user when the file there was damaged (kept aside first).
    Saved { list: Vec<Pair>, done: usize, warn: Option<String> },
    /// Not written (the changes wait for the next save): the file could not be read (`reading`)
    /// or not written, Windows' words for why, and a damaged file's line as for `Saved`.
    Failed { reading: bool, why: String, warn: Option<String> },
}

/// What a read of pairs.json found.
enum OnDisk {
    Missing,
    List(Vec<Pair>),
    Damaged,
}

/// pairs.json: the list, whole or not at all. A file that cannot be understood is kept aside
/// (pairs.json.broken) rather than silently replaced by an empty list; one that is there but
/// cannot be read right now (another program holds it) is never saved over. The window's changes
/// are staged (`stage`) and saved off its thread (`flush`), each onto the list as it is on disk
/// right then, in the order made, under one write lock; at exit `finish` waits a bounded time
/// and then stops the store, as prefs do.
pub struct Pairs {
    path: PathBuf,
    unreadable: AtomicBool,
    /// The window's changes that are not in the file yet, oldest first.
    changes: Mutex<Vec<Change>>,
    /// The list as last loaded or saved: what the changes go onto when the file is missing or
    /// damaged.
    own: Mutex<Vec<Pair>>,
    write: Mutex<()>,
    /// Stopped (`stop`, at exit when `finish` gave up): nothing more is written but a write
    /// already inside `write_atomic` (whole or not at all).
    stopped: AtomicBool,
    /// A portable copy's drive: sides on it are kept as `?:\...` and found again on read.
    drive: Option<char>,
    /// A portable copy in a folder it cannot write to: the list is read, the window's changes go
    /// onto it in memory, and nothing is written.
    memory_only: bool,
}

/// A lock that a panic elsewhere does not turn into a second one.
fn locked<X>(m: &Mutex<X>) -> MutexGuard<'_, X> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

impl Pairs {
    pub fn new(path: PathBuf) -> Pairs {
        Pairs { path, unreadable: Default::default(), changes: Default::default(), own: Default::default(), write: Default::default(), stopped: Default::default(), drive: None, memory_only: false }
    }

    /// The store of a portable copy on `drive` (`Pair::kept`); with `memory_only`, one that never
    /// writes (its folder cannot be written).
    pub fn portable(path: PathBuf, drive: Option<char>, memory_only: bool) -> Pairs {
        Pairs { drive, memory_only, ..Pairs::new(path) }
    }

    pub fn is_memory_only(&self) -> bool {
        self.memory_only
    }

    /// pairs.json's path.
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// The list as pairs.json has it right now, with nothing moved aside and no state of the store
    /// changed: None when it is missing, damaged or cannot be read.
    pub fn on_disk(&self) -> Option<Vec<Pair>> {
        match Pairs::portable(self.path.clone(), self.drive, true).read(1) {
            Ok(OnDisk::List(v)) => Some(v),
            _ => None,
        }
    }

    /// pairs.json read, `tries` tries 100 ms apart while it is there but cannot be read. Moves
    /// nothing aside.
    fn read(&self, tries: u32) -> std::io::Result<OnDisk> {
        Ok(match self.read_as_saved(tries)? {
            OnDisk::List(v) => OnDisk::List(v.into_iter().map(|p| Self::tidy(p).resolved(self.drive)).collect()),
            other => other,
        })
    }

    /// As `read`, with each pair as the file has it: ids not mended or made, sides not resolved.
    fn read_as_saved(&self, tries: u32) -> std::io::Result<OnDisk> {
        let mut left = tries.max(1);
        let bytes = loop {
            match std::fs::read(&self.path) {
                Ok(b) => break b,
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                    self.unreadable.store(false, Ordering::SeqCst);
                    return Ok(OnDisk::Missing);
                }
                Err(e) => {
                    left -= 1;
                    if left == 0 {
                        self.unreadable.store(true, Ordering::SeqCst);
                        return Err(e);
                    }
                    std::thread::sleep(std::time::Duration::from_millis(100));
                }
            }
        };
        self.unreadable.store(false, Ordering::SeqCst);
        Ok(match std::str::from_utf8(&bytes).ok().and_then(|t| serde_json::from_str::<Vec<Pair>>(t).ok()) {
            Some(v) => OnDisk::List(v),
            None => OnDisk::Damaged,
        })
    }

    /// A damaged pairs.json kept aside (replacing an older copy); the line for the user.
    fn keep_aside(&self) -> String {
        let keep = self.path.with_extension("json.broken");
        let _ = std::fs::remove_file(&keep);
        let _ = std::fs::rename(&self.path, &keep);
        format!("The list of pairs could not be read; it was kept as {}.", keep.display())
    }

    /// The pairs, and a line for the user when the file was damaged (kept aside). An error: the
    /// file is there but could not be read in `tries` tries 100 ms apart; until a load succeeds,
    /// `save` refuses.
    pub fn load(&self, tries: u32) -> std::io::Result<(Vec<Pair>, Option<String>)> {
        let (v, warn) = match self.read(tries)? {
            OnDisk::Missing => (Vec::new(), None),
            OnDisk::List(v) => (v, None),
            // Memory only: nothing is renamed or deleted, the damaged file stays where it is.
            OnDisk::Damaged if self.memory_only => (Vec::new(), Some(format!("The list of pairs could not be read; it is left as it is ({}).", self.path.display()))),
            OnDisk::Damaged => (Vec::new(), Some(self.keep_aside())),
        };
        *locked(&self.own) = v.clone();
        Ok((v, warn))
    }

    pub fn unreadable(&self) -> bool {
        self.unreadable.load(Ordering::SeqCst)
    }

    /// One change of the window's, kept until it is in the file (`flush` writes it).
    pub fn stage(&self, c: Change) {
        locked(&self.changes).push(c);
    }

    /// The changes not in the file yet, oldest first.
    pub fn pending(&self) -> Vec<Change> {
        locked(&self.changes).clone()
    }

    /// From now on nothing is written: `flush` checks it after taking the write lock, before a
    /// damaged file is moved aside and right before writing, so only a write already inside
    /// `write_atomic` can still land (whole or not at all). Changes still waiting are lost, as
    /// when the process ends.
    pub fn stop(&self) {
        self.stopped.store(true, Ordering::SeqCst);
    }

    pub fn stopped(&self) -> bool {
        self.stopped.load(Ordering::SeqCst)
    }

    /// Save the staged changes: read the file afresh (another VibeSync's pairs stay), put every
    /// change onto it in order, write the result, and only then forget the changes. While the
    /// file cannot be read or written nothing is forgotten: the changes wait for the next save. A
    /// missing or damaged file (kept aside first) is replaced by the list as last loaded or saved,
    /// with the changes. `report` hears what came of it while the write lock is still held, so
    /// reports arrive in the order the saves were made. Its own pairs' folders of the pairs a
    /// save removed go after that save, and so does the last sync a `Forget` names.
    pub fn flush(&self, report: impl FnOnce(Flushed)) {
        let _w = locked(&self.write);
        report(self.flush_locked());
    }

    fn flush_locked(&self) -> Flushed {
        // Stopped while this waited for the write: nothing more lands.
        if self.stopped() {
            return Flushed::Nothing;
        }
        let todo = self.pending();
        if todo.is_empty() {
            return Flushed::Nothing;
        }
        // Memory only: the changes go onto the list as loaded, nothing is read again or written,
        // and no pair's folder is removed.
        if self.memory_only {
            let mut list = locked(&self.own).clone();
            for c in &todo {
                c.apply(&mut list);
            }
            locked(&self.changes).drain(..todo.len());
            *locked(&self.own) = list.clone();
            return Flushed::Saved { list, done: todo.len(), warn: None };
        }
        let (base, warn) = match self.read(5) {
            Ok(OnDisk::List(v)) => (v, None),
            Ok(OnDisk::Missing) => (locked(&self.own).clone(), None),
            // Stopped while it was read: the person's file is not moved aside either.
            Ok(OnDisk::Damaged) if self.stopped() => return Flushed::Nothing,
            Ok(OnDisk::Damaged) => (locked(&self.own).clone(), Some(self.keep_aside())),
            Err(e) => return Flushed::Failed { reading: true, why: crate::copy::describe(&e), warn: None },
        };
        let mut list = base;
        for c in &todo {
            c.apply(&mut list);
        }
        // Stopped while it was read and the changes put on: nothing lands.
        if self.stopped() {
            return Flushed::Nothing;
        }
        if let Err(e) = self.save(&list) {
            return Flushed::Failed { reading: false, why: crate::copy::describe(&e), warn };
        }
        locked(&self.changes).drain(..todo.len());
        *locked(&self.own) = list.clone();
        for c in &todo {
            if self.stopped() {
                continue;
            }
            match c {
                Change::Remove { data, .. } => {
                    let _ = std::fs::remove_dir_all(data);
                }
                Change::Forget { data, generation } => {
                    let state = crate::state::path(data);
                    if !matches!(crate::state::gen_on_disk(&state), Ok(g) if g != *generation) {
                        let _ = std::fs::remove_file(&state);
                        let _ = std::fs::remove_file(data.join("last.json"));
                    }
                }
                Change::Put(_) => {}
            }
        }
        Flushed::Saved { list, done: todo.len(), warn }
    }

    /// At exit: what is still staged goes onto the file as it is now (`flush`), on a thread of
    /// its own, waited for at most `limit` (`prefs::EXIT_WAIT`): pairs.json on a share that
    /// stopped answering never holds the exit for good. True when the save ended in time; on a
    /// give-up the store is stopped, so nothing is written after it, and the changes not written
    /// are lost, as when the process ends.
    pub fn finish(self: &std::sync::Arc<Self>, limit: std::time::Duration) -> bool {
        let me = self.clone();
        let (tx, rx) = std::sync::mpsc::channel::<()>();
        std::thread::spawn(move || {
            me.flush(|_| {});
            let _ = tx.send(());
        });
        if rx.recv_timeout(limit).is_err() {
            self.stop();
            return false;
        }
        true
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
        if self.unreadable() {
            return Err(std::io::Error::other("the list of pairs on disk could not be read, so nothing is saved over it"));
        }
        if self.memory_only {
            return Ok(());
        }
        let kept: Vec<Pair> = pairs.iter().map(|p| p.kept(self.drive)).collect();
        crate::prefs::write_atomic(&self.path, &serde_json::to_vec_pretty(&kept).unwrap())
    }
}

/// The folders pairs.json at `path` holds for the pair `id` right now, read as the window reads it
/// (`drive`: a portable copy's drive), with nothing moved aside or written. Ok(None): the pair is
/// not in the list. Err: cannot tell, because the file is missing, cannot be read or understood,
/// or the pair is not found while the list holds a pair without a valid id of its own (an id is
/// made for it at every read, so the window's copy of it is never found by its id).
pub fn saved_folders(path: &Path, id: &str, drive: Option<char>) -> std::io::Result<Option<(PathBuf, PathBuf)>> {
    saved_pair(path, id, drive).map(|p| p.map(|p| (p.left, p.right)))
}

/// As `saved_folders`, with the settings from the same read of pairs.json.
pub(crate) fn saved_pair(path: &Path, id: &str, drive: Option<char>) -> std::io::Result<Option<Pair>> {
    let store = Pairs::portable(path.to_path_buf(), drive, true);
    match store.read_as_saved(5)? {
        OnDisk::List(v) => {
            let unsure = v.iter().any(|p| !valid_id(&p.id));
            match v.into_iter().map(|p| Pairs::tidy(p).resolved(drive)).find(|p| p.id == id) {
                Some(p) => Ok(Some(p)),
                None if unsure => Err(std::io::Error::new(std::io::ErrorKind::InvalidData, "a pair in the list has no id of its own")),
                None => Ok(None),
            }
        }
        // Gone (deleted while a window was open): the window writes it back at its next save, as
        // 0.2.5 did, and syncs until then.
        OnDisk::Missing => Err(std::io::Error::new(std::io::ErrorKind::NotFound, "there is no list of pairs")),
        OnDisk::Damaged => Err(std::io::Error::new(std::io::ErrorKind::InvalidData, "the list of pairs could not be understood")),
    }
}
