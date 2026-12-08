//! The plan: what a sync will do, worked out before it writes anything. Pure: two folder trees
//! (anything that lists a folder, `Tree`), the last-sync state, and the mode in; one row per
//! file and folder out, each with the action it proposes, what can be chosen instead, and the
//! totals and safety stop's verdict.
//!
//! Both trees and the state are walked together, one folder at a time, depth first. The rows
//! come out in tree order: a folder's row, its files, then its subfolders (each followed by its
//! own rows). A folder's rows are the contiguous run after it with a greater depth.
//!
//! Two-way, a side's entry is new (no record), unchanged or changed (against its record), or
//! deleted (a record, no entry). Records only ever say "this was on both sides after the last
//! sync", so without one nothing is ever removed: the first sync copies what is on one side
//! only, both ways.

use crate::exclude::{Exclusions, fold};
use crate::state::{NONE, State};
use std::collections::{HashMap, HashSet};

/// FILETIME ticks per second, and the tolerance for "same time": FAT, exFAT and many NAS keep
/// modified times in 2 s steps.
pub const TICKS: u64 = 10_000_000;
pub const TIME_TOLERANCE: u64 = 2 * TICKS;
/// Our own folder in each side (markers, old versions); never compared, copied or removed, at
/// any depth (a folder that is also a side of another pair has one too).
pub const STORE_DIR: &str = ".vibesync";
/// A copy on its way into place is `<name>.<token>.vstmp` (the token: six hex digits of the
/// pair's id); a leftover one is an interrupted sync's. A user's own `x.vstmp` is just a file.
pub const TEMP_SUFFIX: &str = ".vstmp";

/// The temp name a pair copies `name` to. A name so long that the 13 more units would pass the
/// file system's 255 (window round 1: such a file could never be copied) gets a short temp name
/// in the same folder instead: `vs-<16 hex digits of the name's hash>.<token>.vstmp`, still one
/// of ours (`is_temp`).
pub fn temp_name(name: &std::ffi::OsStr, pair_id: &str) -> std::ffi::OsString {
    use std::hash::{Hash, Hasher};
    use std::os::windows::ffi::OsStrExt;
    let tail = format!(".{}{TEMP_SUFFIX}", temp_token(pair_id));
    if name.encode_wide().count() + tail.len() > 255 {
        let mut h = std::collections::hash_map::DefaultHasher::new();
        name.hash(&mut h);
        return format!("vs-{:016x}{tail}", h.finish()).into();
    }
    let mut t = name.to_owned();
    t.push(tail);
    t
}

/// The six hex digits a pair's temp names carry (lower case).
fn temp_token(pair_id: &str) -> String {
    pair_id.chars().filter(|c| c.is_ascii_hexdigit()).chain(std::iter::repeat('0')).take(6).collect::<String>().to_ascii_lowercase()
}

/// One of this pair's own temp names (`is_temp` with the pair's token): only such a leftover is
/// ever moved aside. Another pair's, or a person's own file that merely looks like one, is left
/// where it is (the compare still never syncs it).
pub fn is_own_temp(name: &str, pair_id: &str) -> bool {
    let b = name.as_bytes();
    is_temp(name) && b[b.len() - 12..b.len() - 6].eq_ignore_ascii_case(temp_token(pair_id).as_bytes())
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Kind {
    File,
    Dir,
    /// A symbolic link, junction or mount point: never followed, never copied.
    Link,
    /// A cloud file whose data is not on this PC (OneDrive "online only"): reading it would
    /// download it, so it is left alone.
    Placeholder,
    /// A name that is not valid Unicode (NTFS allows it; nothing can copy it by name).
    BadName,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Item {
    pub name: String,
    pub kind: Kind,
    pub size: u64,
    /// Last write time, FILETIME ticks.
    pub mtime: u64,
    /// The file system's id for it (NTFS file index); 0 when there is none.
    pub id: u64,
}

/// Lists one folder of a tree, by its path from the tree's root ("" is the root, `a\b` below).
pub trait Tree {
    fn list(&self, rel: &str) -> std::io::Result<Vec<Item>>;
}

/// The content compare: do `left\rel` and `right\rel` hold the same bytes?
pub trait Bytes {
    fn same(&self, rel: &str) -> std::io::Result<bool>;
}

/// For the time compare (never asked).
pub struct NoBytes;

impl Bytes for NoBytes {
    fn same(&self, _: &str) -> std::io::Result<bool> {
        Err(std::io::Error::other("no content compare"))
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Meta {
    pub size: u64,
    pub mtime: u64,
    pub id: u64,
}

/// One side of a row, as listed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Ent {
    pub kind: Kind,
    pub size: u64,
    pub mtime: u64,
    pub id: u64,
}

impl Ent {
    pub fn meta(&self) -> Meta {
        Meta { size: self.size, mtime: self.mtime, id: self.id }
    }
    fn of(i: &Item) -> Ent {
        Ent { kind: i.kind, size: i.size, mtime: i.mtime, id: i.id }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Mode {
    /// Changes on either side go to the other.
    #[default]
    TwoWay,
    /// The right becomes a copy of the left.
    Mirror,
    /// New and changed files go from left to right; nothing is removed.
    Update,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Compare {
    /// Size and modified time (2 s tolerance).
    #[default]
    Time,
    /// The bytes themselves (both files read).
    Content,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Side {
    Left,
    Right,
}

impl Side {
    pub fn other(self) -> Side {
        match self {
            Side::Left => Side::Right,
            Side::Right => Side::Left,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Action {
    /// Nothing to do: the same on both sides.
    Same,
    /// Copy the left's to the right (new there, or replacing the right's).
    CopyRight,
    CopyLeft,
    /// Remove from the left (into the left's old versions).
    RemoveLeft,
    RemoveRight,
    /// The left moved it: rename the right's to match.
    MoveRight,
    MoveLeft,
    /// Both stay: the older one is renamed `name (conflict YYYY-MM-DD).ext` and both are
    /// copied across.
    KeepBoth,
    Skip,
}

impl Action {
    /// Puts something on that side.
    pub fn writes(self, side: Side) -> bool {
        match side {
            Side::Left => matches!(self, Action::CopyLeft | Action::MoveLeft | Action::KeepBoth),
            Side::Right => matches!(self, Action::CopyRight | Action::MoveRight | Action::KeepBoth),
        }
    }

    pub fn copy_to(side: Side) -> Action {
        match side {
            Side::Left => Action::CopyLeft,
            Side::Right => Action::CopyRight,
        }
    }

    pub fn remove_from(side: Side) -> Action {
        match side {
            Side::Left => Action::RemoveLeft,
            Side::Right => Action::RemoveRight,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Shape {
    /// A file on both sides.
    FileBoth,
    /// Only the left has it (a file, or a folder: see `Row::dir`).
    LeftOnly,
    RightOnly,
    /// A folder on both sides.
    DirBoth,
    /// A file on one side, a folder on the other: handled whole (the folder's contents are not
    /// rows of their own).
    Clash,
    /// Moved on one side: the other side renames its copy (from `Plan::partner`).
    Move,
    /// The old place of a moved file (hidden; done with its move).
    MovedAway,
    /// Left alone: a link, an online-only file, an unreadable folder, a name Windows cannot
    /// copy, a failed content compare (`Plan::notes` says which).
    Special,
}

/// What happened, as the row's line says it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Why {
    Same,
    NewLeft,
    NewRight,
    ChangedLeft,
    ChangedRight,
    /// Deleted on the left since the last sync (so: remove the right's).
    DeletedLeft,
    DeletedRight,
    BothChanged,
    BothNew,
    DeletedLeftChangedRight,
    ChangedLeftDeletedRight,
    /// Mirror and update: no state, just what is there.
    OnlyLeft,
    OnlyRight,
    Differs,
    LeftNewer,
    RightNewer,
    TypeClash,
    TypeChangedLeft,
    TypeChangedRight,
    MovedLeft,
    MovedRight,
    LeftAlone,
}

impl Why {
    pub fn text(self) -> &'static str {
        match self {
            Why::Same => "the same on both sides",
            Why::NewLeft => "new on the left",
            Why::NewRight => "new on the right",
            Why::ChangedLeft => "changed on the left since the last sync",
            Why::ChangedRight => "changed on the right since the last sync",
            Why::DeletedLeft => "deleted on the left since the last sync",
            Why::DeletedRight => "deleted on the right since the last sync",
            Why::BothChanged => "changed on both sides since the last sync",
            Why::BothNew => "new on both sides, and they differ",
            Why::DeletedLeftChangedRight => "deleted on the left, changed on the right",
            Why::ChangedLeftDeletedRight => "changed on the left, deleted on the right",
            Why::OnlyLeft => "only on the left",
            Why::OnlyRight => "only on the right",
            Why::Differs => "the right differs from the left",
            Why::LeftNewer => "newer on the left",
            Why::RightNewer => "differs, and the right is not older",
            Why::TypeClash => "a file on one side, a folder on the other",
            Why::TypeChangedLeft => "turned from a file into a folder (or back) on the left",
            Why::TypeChangedRight => "turned from a file into a folder (or back) on the right",
            Why::MovedLeft => "moved on the left",
            Why::MovedRight => "moved on the right",
            Why::LeftAlone => "left alone",
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Row {
    /// Its name: the left's, or the right's when only the right has it.
    pub name: Box<str>,
    /// The folder row it is in (`NONE`: the top).
    pub parent: u32,
    pub depth: u16,
    /// A folder row (one with rows of its own below it).
    pub dir: bool,
    pub shape: Shape,
    pub why: Why,
    pub l: Option<Ent>,
    pub r: Option<Ent>,
    /// Its last-sync record (an index into `Plan::old`), `NONE` when there is none.
    pub rec: u32,
    /// A conflict: never resolved silently (proposed Skip).
    pub conflict: bool,
    pub proposed: Action,
    /// What the user chose instead (None: as proposed).
    pub chosen: Option<Action>,
    /// What will happen (a folder's follows from what happens inside it; see `refresh`).
    pub effective: Action,
    /// The side whose name changes to the other's letter case (`Readme` -> `README`).
    pub case_fix: Option<Side>,
    /// Left alone with everything below it: its old records under it are kept as they are.
    pub keep_below: bool,
}

impl Row {
    pub fn own(&self) -> Action {
        self.chosen.unwrap_or(self.proposed)
    }

    pub fn ent(&self, side: Side) -> Option<Ent> {
        match side {
            Side::Left => self.l,
            Side::Right => self.r,
        }
    }

    /// The side that has it, for a one-sided row.
    pub fn only(&self) -> Option<Side> {
        match self.shape {
            Shape::LeftOnly => Some(Side::Left),
            Shape::RightOnly => Some(Side::Right),
            _ => None,
        }
    }
}

pub struct Options<'a> {
    pub mode: Mode,
    pub compare: Compare,
    pub exclusions: &'a Exclusions,
}

#[derive(Debug, Default)]
pub struct Plan {
    pub rows: Vec<Row>,
    pub mode: Mode,
    pub compare: Compare,
    /// The state this plan was made against (empty: none, the first sync or a one-way mode).
    pub old: State,
    pub stateful: bool,
    pub left_files: u64,
    pub left_bytes: u64,
    pub right_files: u64,
    pub right_bytes: u64,
    /// Names of a temp copy's shape (an interrupted sync's leftovers, any pair's): never compared.
    /// The sync moves to old versions only its own pair's, on the sides it writes.
    pub temps: Vec<(Side, String)>,
    /// The right's own name where it differs from the left's in letter case.
    pub other_names: HashMap<u32, Box<str>>,
    /// Why a row is left alone, in words.
    pub notes: HashMap<u32, String>,
    /// Files and bytes in a folder handled whole (a clash, an Update's folder only on the right).
    pub counts: HashMap<u32, (u64, u64)>,
    /// Online-only files in such a folder: not copied, but they leave with it when it is set
    /// aside whole (the safety stop and the result count them).
    pub online: HashMap<u32, u64>,
    /// A move's two rows: its new place <-> its old one.
    pub partner: HashMap<u32, u32>,
    /// A side's folder itself could not be read: nothing is planned.
    pub root_error: Option<String>,
}

pub fn join(rel: &str, name: &str) -> String {
    if rel.is_empty() { name.to_string() } else { format!("{rel}\\{name}") }
}

pub fn same_time(a: u64, b: u64) -> bool {
    a.abs_diff(b) <= TIME_TOLERANCE
}

/// A side's entry against its own record of that same side: exact, no 2 s slack. Each side's
/// record was read back from that side (the compare's listing, or the copy's own stat after it
/// was stamped and put in place), so a file nobody touched lists the very same size and time. A
/// same-size edit a second after a sync must read as changed; a time that differs for any other
/// reason only costs more (a copy of that side, or a conflict), it never loses an edit.
fn same_meta(e: &Item, m: &Meta) -> bool {
    e.size == m.size && e.mtime == m.mtime
}

/// Never compared, copied or removed, whatever the exclusions say: our own folder, a drive's
/// recycle bin and system folder.
fn is_ours_or_systems(name: &str) -> bool {
    let f = fold(name);
    f == ".VIBESYNC" || f == "$RECYCLE.BIN" || f == "SYSTEM VOLUME INFORMATION"
}

/// One of our temp names (`<name>.<6 hex>.vstmp`)? Bytes only (all ASCII at the end): a name is
/// never cut inside a character.
pub fn is_temp(name: &str) -> bool {
    let b = name.as_bytes();
    let n = b.len();
    n > 13 && b[n - 6..].eq_ignore_ascii_case(b".vstmp") && b[n - 13] == b'.' && b[n - 12..n - 6].iter().all(|c| c.is_ascii_hexdigit())
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum St {
    Absent,
    New,
    Unchanged,
    Changed,
    Deleted,
}

fn st(x: Option<&Item>, rec: Option<&crate::state::Rec>, side: Side) -> St {
    match (x, rec) {
        (None, None) => St::Absent,
        (Some(_), None) => St::New,
        (None, Some(_)) => St::Deleted,
        (Some(x), Some(r)) => {
            let kind = if r.dir { Kind::Dir } else { Kind::File };
            if x.kind == kind && (kind == Kind::Dir || same_meta(x, &r.meta(side))) { St::Unchanged } else { St::Changed }
        }
    }
}

struct Dec {
    shape: Shape,
    why: Why,
    proposed: Action,
    conflict: bool,
    dir: bool,
    case_fix: Option<Side>,
    /// Walk into it: (left has it, right has it, its records count).
    expand: Option<(bool, bool, bool)>,
    /// Count this side's tree (a folder handled whole).
    count: Option<Side>,
    note: Option<String>,
    keep_below: bool,
}

impl Dec {
    fn new(shape: Shape, why: Why, proposed: Action) -> Dec {
        Dec { shape, why, proposed, conflict: false, dir: false, case_fix: None, expand: None, count: None, note: None, keep_below: false }
    }
    fn conflict(shape: Shape, why: Why) -> Dec {
        Dec { conflict: true, ..Dec::new(shape, why, Action::Skip) }
    }
    fn special(note: String, dir: bool) -> Dec {
        Dec { note: Some(note), keep_below: dir, ..Dec::new(Shape::Special, Why::LeftAlone, Action::Skip) }
    }
}

fn side_word(s: Side) -> &'static str {
    match s {
        Side::Left => "left",
        Side::Right => "right",
    }
}

/// What to do with one name of a folder: its entry on each side and its record (only when the
/// folder's records count).
fn decide(l: Option<&Item>, r: Option<&Item>, rec: Option<&crate::state::Rec>, rel: &str, opt: &Options, bytes: &dyn Bytes) -> Option<Dec> {
    use Kind::*;
    let special = |x: Option<&Item>| x.map(|i| i.kind).filter(|k| matches!(k, Link | Placeholder | BadName));
    for (side, x) in [(Side::Left, l), (Side::Right, r)] {
        if let Some(k) = special(x) {
            let w = side_word(side);
            let note = match k {
                Link => format!("A link on the {w} (a symbolic link or junction): never followed or copied."),
                Placeholder => format!("Online-only on the {w}: not downloaded to compare or copy it."),
                _ => format!("Its name on the {w} is not valid Unicode; nothing can copy it by name. Rename it to sync it."),
            };
            let dir = l.is_some_and(|i| i.kind == Dir) || r.is_some_and(|i| i.kind == Dir) || k == Link;
            return Some(Dec::special(note, dir));
        }
    }
    let two = opt.mode == Mode::TwoWay;
    let (lk, rk) = (l.map(|i| i.kind), r.map(|i| i.kind));
    // Equal as the compare method says (files of one size; Content reads both).
    let equal = |a: &Item, b: &Item| -> std::io::Result<bool> {
        if a.size != b.size {
            return Ok(false);
        }
        match opt.compare {
            Compare::Time => Ok(same_time(a.mtime, b.mtime)),
            Compare::Content => bytes.same(rel),
        }
    };
    let (ls, rs) = (st(l, rec, Side::Left), st(r, rec, Side::Right));
    let mut d = match (lk, rk) {
        (None, None) => return None,
        (Some(File), None) => match opt.mode {
            Mode::TwoWay => match (rec, ls) {
                (Some(_), St::Unchanged) => Dec::new(Shape::LeftOnly, Why::DeletedRight, Action::RemoveLeft),
                (Some(_), _) => Dec::conflict(Shape::LeftOnly, Why::ChangedLeftDeletedRight),
                (None, _) => Dec::new(Shape::LeftOnly, Why::NewLeft, Action::CopyRight),
            },
            _ => Dec::new(Shape::LeftOnly, Why::OnlyLeft, Action::CopyRight),
        },
        (None, Some(File)) => match opt.mode {
            Mode::TwoWay => match (rec, rs) {
                (Some(_), St::Unchanged) => Dec::new(Shape::RightOnly, Why::DeletedLeft, Action::RemoveRight),
                (Some(_), _) => Dec::conflict(Shape::RightOnly, Why::DeletedLeftChangedRight),
                (None, _) => Dec::new(Shape::RightOnly, Why::NewRight, Action::CopyLeft),
            },
            Mode::Mirror => Dec::new(Shape::RightOnly, Why::OnlyRight, Action::RemoveRight),
            Mode::Update => Dec::new(Shape::RightOnly, Why::OnlyRight, Action::Skip),
        },
        (Some(File), Some(File)) => {
            let (a, b) = (l.unwrap(), r.unwrap());
            let rec_file = rec.filter(|x| !x.dir);
            // Exactly one side differs from its own record. By time, "within 2 s of the other side"
            // cannot tell a same-size edit made just after a sync from the file as it was, so the
            // changed side goes across; called the same, the next sync would record the edit as in
            // sync and a later edit on the other side would copy over it.
            let one_changed = two && rec_file.is_some() && (ls == St::Changed) != (rs == St::Changed);
            if two && rec_file.is_some() && ls == St::Unchanged && rs == St::Unchanged {
                Dec::new(Shape::FileBoth, Why::Same, Action::Same)
            } else {
                match equal(a, b) {
                    Err(e) => return Some(Dec::special(format!("Could not compare the contents: {}.", crate::copy::describe(&e)), false)),
                    Ok(true) if one_changed && opt.compare == Compare::Time => {
                        if ls == St::Changed {
                            Dec::new(Shape::FileBoth, Why::ChangedLeft, Action::CopyRight)
                        } else {
                            Dec::new(Shape::FileBoth, Why::ChangedRight, Action::CopyLeft)
                        }
                    }
                    Ok(true) => Dec::new(Shape::FileBoth, Why::Same, Action::Same),
                    Ok(false) => match opt.mode {
                        Mode::TwoWay => match (rec_file, ls, rs) {
                            (Some(_), St::Changed, St::Unchanged) => Dec::new(Shape::FileBoth, Why::ChangedLeft, Action::CopyRight),
                            (Some(_), St::Unchanged, St::Changed) => Dec::new(Shape::FileBoth, Why::ChangedRight, Action::CopyLeft),
                            (Some(_), _, _) => Dec::conflict(Shape::FileBoth, Why::BothChanged),
                            (None, _, _) => Dec::conflict(Shape::FileBoth, Why::BothNew),
                        },
                        Mode::Mirror => Dec::new(Shape::FileBoth, Why::Differs, Action::CopyRight),
                        Mode::Update => {
                            if a.mtime > b.mtime + TIME_TOLERANCE {
                                Dec::new(Shape::FileBoth, Why::LeftNewer, Action::CopyRight)
                            } else {
                                Dec::new(Shape::FileBoth, Why::RightNewer, Action::Skip)
                            }
                        }
                    },
                }
            }
        }
        (Some(Dir), Some(Dir)) => {
            let counts = two && rec.is_some_and(|x| x.dir);
            Dec { dir: true, expand: Some((true, true, counts)), ..Dec::new(Shape::DirBoth, Why::Same, Action::Same) }
        }
        (Some(Dir), None) => {
            let d = match (opt.mode, rec) {
                (Mode::TwoWay, Some(x)) if x.dir => Dec { expand: Some((true, false, true)), ..Dec::new(Shape::LeftOnly, Why::DeletedRight, Action::RemoveLeft) },
                (Mode::TwoWay, _) => Dec { expand: Some((true, false, false)), ..Dec::new(Shape::LeftOnly, Why::NewLeft, Action::CopyRight) },
                _ => Dec { expand: Some((true, false, false)), ..Dec::new(Shape::LeftOnly, Why::OnlyLeft, Action::CopyRight) },
            };
            Dec { dir: true, ..d }
        }
        (None, Some(Dir)) => {
            let d = match (opt.mode, rec) {
                (Mode::TwoWay, Some(x)) if x.dir => Dec { expand: Some((false, true, true)), ..Dec::new(Shape::RightOnly, Why::DeletedLeft, Action::RemoveRight) },
                (Mode::TwoWay, _) => Dec { expand: Some((false, true, false)), ..Dec::new(Shape::RightOnly, Why::NewRight, Action::CopyLeft) },
                (Mode::Mirror, _) => Dec { expand: Some((false, true, false)), ..Dec::new(Shape::RightOnly, Why::OnlyRight, Action::RemoveRight) },
                // Update never removes: the folder is one row, left alone unless chosen.
                (Mode::Update, _) => Dec { count: Some(Side::Right), ..Dec::new(Shape::RightOnly, Why::OnlyRight, Action::Skip) },
            };
            Dec { dir: d.expand.is_some(), ..d }
        }
        // A file on one side, a folder on the other.
        _ => {
            let count = if lk == Some(Dir) { Some(Side::Left) } else { Some(Side::Right) };
            let d = match opt.mode {
                Mode::TwoWay => {
                    // One side still the very file it was: the other side's change goes over.
                    match rec.filter(|x| !x.dir) {
                        Some(_) if lk == Some(File) && ls == St::Unchanged => Dec::new(Shape::Clash, Why::TypeChangedRight, Action::CopyLeft),
                        Some(_) if rk == Some(File) && rs == St::Unchanged => Dec::new(Shape::Clash, Why::TypeChangedLeft, Action::CopyRight),
                        _ => Dec::conflict(Shape::Clash, Why::TypeClash),
                    }
                }
                Mode::Mirror => Dec::new(Shape::Clash, Why::TypeClash, Action::CopyRight),
                Mode::Update => Dec::new(Shape::Clash, Why::TypeClash, Action::Skip),
            };
            Dec { count, ..d }
        }
    };
    // Letter case: two-way follows the side whose name changed since the last sync (neither
    // without a record); one way, the right takes the left's.
    if let (Some(a), Some(b)) = (l, r)
        && a.name != b.name
        && d.shape != Shape::Clash
    {
        d.case_fix = if two {
            match rec {
                Some(x) if b.name == x.name_on(Side::Right) && a.name != x.name_on(Side::Left) => Some(Side::Right),
                Some(x) if a.name == x.name_on(Side::Left) && b.name != x.name_on(Side::Right) => Some(Side::Left),
                _ => None,
            }
        } else {
            Some(Side::Right)
        };
    }
    Some(d)
}


struct Frame {
    rel: String,
    depth: u16,
    l_has: bool,
    r_has: bool,
    stateful: bool,
    /// This folder's row (and the right's name when it differs), pushed when the frame is taken
    /// up (None: the top).
    pending: Option<(Row, Option<Box<str>>)>,
}

/// One side's entries of a folder, by folded name; our temp leftovers go to `temps`; names that
/// two entries share (a case-sensitive folder holding `a.txt` and `A.txt`) go to `twins`.
fn entries(items: Vec<Item>, rel: &str, side: Side, opt: &Options, temps: &mut Vec<(Side, String)>, twins: &mut HashSet<String>) -> HashMap<String, Item> {
    let mut out: HashMap<String, Item> = HashMap::with_capacity(items.len());
    for it in items {
        if is_ours_or_systems(&it.name) {
            continue;
        }
        let path = join(rel, &it.name);
        if it.kind == Kind::File && is_temp(&it.name) {
            temps.push((side, path));
            continue;
        }
        if opt.exclusions.excludes(&path, &it.name) {
            continue;
        }
        let key = fold(&it.name);
        if out.contains_key(&key) {
            twins.insert(key);
            continue;
        }
        out.insert(key, it);
    }
    out
}

/// Files and bytes below a folder of one side (not excluded; links not followed): what a copy
/// of the folder copies (online-only files are left alone like links, and not counted), and
/// the online-only files apart (they go along when the folder is set aside whole).
fn count_tree(t: &dyn Tree, rel: &str, opt: &Options) -> ((u64, u64), u64) {
    let (mut files, mut bytes, mut online) = (0, 0, 0);
    let mut stack = vec![rel.to_string()];
    while let Some(dir) = stack.pop() {
        let Ok(items) = t.list(&dir) else { continue };
        for it in items {
            let path = join(&dir, &it.name);
            if is_ours_or_systems(&it.name) || opt.exclusions.excludes(&path, &it.name) {
                continue;
            }
            match it.kind {
                Kind::File if !is_temp(&it.name) => {
                    files += 1;
                    bytes += it.size;
                }
                Kind::Dir => stack.push(path),
                Kind::Placeholder => online += 1,
                Kind::File | Kind::Link | Kind::BadName => {}
            }
        }
    }
    ((files, bytes), online)
}

/// Work out the sync. `state`: the last-sync state (two-way only; None for a first sync).
pub fn plan(left: &dyn Tree, right: &dyn Tree, state: Option<State>, opt: &Options, bytes: &dyn Bytes) -> Plan {
    let two = opt.mode == Mode::TwoWay;
    let state = if two { state } else { None };
    let mut p = Plan { mode: opt.mode, compare: opt.compare, stateful: state.is_some(), old: state.unwrap_or_default(), ..Plan::default() };
    let mut stack = vec![Frame { rel: String::new(), depth: 0, l_has: true, r_has: true, stateful: p.stateful, pending: None }];
    while let Some(f) = stack.pop() {
        let me = match f.pending {
            Some((row, other)) => {
                let i = p.rows.len() as u32;
                p.rows.push(row);
                if let Some(o) = other {
                    p.other_names.insert(i, o);
                }
                i
            }
            None => NONE,
        };
        let mut failed = None;
        let mut list = |t: &dyn Tree, has: bool, side: Side| -> Vec<Item> {
            if !has || failed.is_some() {
                return Vec::new();
            }
            match t.list(&f.rel) {
                Ok(v) => v,
                Err(e) => {
                    failed = Some(format!("Could not read this folder on the {}: {}.", side_word(side), crate::copy::describe(&e)));
                    Vec::new()
                }
            }
        };
        let li = list(left, f.l_has, Side::Left);
        let ri = list(right, f.r_has, Side::Right);
        if let Some(why) = failed {
            // Nothing below an unreadable folder is compared, so nothing there is touched.
            if me == NONE {
                p.root_error = Some(why);
                p.rows.clear();
                return p;
            }
            let row = &mut p.rows[me as usize];
            row.shape = Shape::Special;
            row.why = Why::LeftAlone;
            row.proposed = Action::Skip;
            row.conflict = false;
            row.dir = false;
            row.keep_below = true;
            p.notes.insert(me, why);
            continue;
        }
        // A set: looked up once per name (a case-sensitive folder can hold thousands of twins).
        let mut twins = HashSet::new();
        let mut lm = entries(li, &f.rel, Side::Left, opt, &mut p.temps, &mut twins);
        let mut rm = entries(ri, &f.rel, Side::Right, opt, &mut p.temps, &mut twins);
        // This folder's records, by folded name (only when its records count).
        let mut recs: HashMap<String, u32> = HashMap::new();
        if f.stateful {
            for &i in p.old.children(&fold(&f.rel)) {
                recs.insert(fold(p.old.recs[i as usize].name()), i);
            }
        }
        let mut keys: Vec<String> = lm.keys().chain(rm.keys()).chain(recs.keys()).cloned().collect();
        keys.sort_unstable();
        keys.dedup();
        let mut dirs: Vec<Frame> = Vec::new();
        for key in keys {
            let (l, r) = (lm.remove(&key), rm.remove(&key));
            let rec_i = recs.get(&key).copied().unwrap_or(NONE);
            let rec = (rec_i != NONE).then(|| &p.old.recs[rec_i as usize]);
            if let Some(x) = &l
                && x.kind == Kind::File
            {
                p.left_files += 1;
                p.left_bytes += x.size;
            }
            if let Some(x) = &r
                && x.kind == Kind::File
            {
                p.right_files += 1;
                p.right_bytes += x.size;
            }
            let name: Box<str> = match (&l, &r, rec) {
                (Some(a), _, _) => a.name.as_str().into(),
                (None, Some(b), _) => b.name.as_str().into(),
                (None, None, Some(x)) => x.name().into(),
                (None, None, None) => continue,
            };
            let rel = join(&f.rel, &name);
            let d = if twins.contains(&key) {
                Some(Dec::special("Two names in this folder differ only in letter case; Windows can keep only one. Rename one to sync them.".into(), true))
            } else {
                decide(l.as_ref(), r.as_ref(), rec, &rel, opt, bytes)
            };
            let Some(d) = d else { continue };
            let row = Row {
                name,
                parent: me,
                depth: f.depth,
                dir: d.dir,
                shape: d.shape,
                why: d.why,
                l: l.as_ref().map(Ent::of),
                r: r.as_ref().map(Ent::of),
                rec: rec_i,
                conflict: d.conflict,
                proposed: d.proposed,
                chosen: None,
                effective: d.proposed,
                case_fix: d.case_fix,
                keep_below: d.keep_below,
            };
            let other: Option<Box<str>> = match (&l, &r) {
                (Some(a), Some(b)) if a.name != b.name => Some(b.name.as_str().into()),
                _ => None,
            };
            if let Some((lh, rh, stateful)) = d.expand {
                dirs.push(Frame { rel, depth: f.depth + 1, l_has: lh, r_has: rh, stateful: stateful && f.stateful, pending: Some((row, other)) });
                continue;
            }
            let i = p.rows.len() as u32;
            if let Some(side) = d.count {
                let tree: &dyn Tree = if side == Side::Left { left } else { right };
                let (c, online) = count_tree(tree, &rel, opt);
                if side == Side::Left {
                    p.left_files += c.0;
                    p.left_bytes += c.1;
                } else {
                    p.right_files += c.0;
                    p.right_bytes += c.1;
                }
                p.counts.insert(i, c);
                if online > 0 {
                    p.online.insert(i, online);
                }
            }
            if let Some(n) = d.note {
                p.notes.insert(i, n);
            }
            if let Some(o) = other {
                p.other_names.insert(i, o);
            }
            p.rows.push(row);
        }
        // Depth first, in name order (the stack pops the last pushed first).
        dirs.reverse();
        stack.extend(dirs);
    }
    if p.stateful {
        find_moves(&mut p);
        p.compact_old();
    }
    p.refresh();
    p
}

/// Moves (two-way, with a state): a file gone from one side whose record's file id, size and
/// time turn up at a new path on that same side, while the other side still has it unchanged at
/// the old path. The other side then renames its copy instead of copying it again and removing
/// the old one. Only one-to-one matches count; anything doubtful stays a copy and a removal.
fn find_moves(p: &mut Plan) {
    for side in [Side::Left, Side::Right] {
        let (src, src_why, dst, dst_why) = match side {
            Side::Left => (Shape::RightOnly, Why::DeletedLeft, Shape::LeftOnly, Why::NewLeft),
            Side::Right => (Shape::LeftOnly, Why::DeletedRight, Shape::RightOnly, Why::NewRight),
        };
        let mut sources: HashMap<u64, Vec<u32>> = HashMap::new();
        for (i, row) in p.rows.iter().enumerate() {
            if row.shape == src && !row.dir && row.why == src_why && row.rec != NONE {
                let m = p.old.recs[row.rec as usize].meta(side);
                if m.id != 0 {
                    sources.entry(m.id).or_default().push(i as u32);
                }
            }
        }
        if sources.is_empty() {
            continue;
        }
        let mut targets: HashMap<u64, Vec<u32>> = HashMap::new();
        for (i, row) in p.rows.iter().enumerate() {
            if row.shape == dst
                && !row.dir
                && row.why == dst_why
                && let Some(e) = row.ent(side)
                && e.kind == Kind::File
                && sources.contains_key(&e.id)
            {
                targets.entry(e.id).or_default().push(i as u32);
            }
        }
        for (id, t) in targets {
            let s = &sources[&id];
            if t.len() != 1 || s.len() != 1 {
                continue;
            }
            let (ti, si) = (t[0], s[0]);
            let m = p.old.recs[p.rows[si as usize].rec as usize].meta(side);
            let e = p.rows[ti as usize].ent(side).unwrap();
            // Exact, as in `st`: a move plus a same-size edit within 2 s is not the same file.
            if e.size != m.size || e.mtime != m.mtime {
                continue;
            }
            let (why, act) = match side {
                Side::Left => (Why::MovedLeft, Action::MoveRight),
                Side::Right => (Why::MovedRight, Action::MoveLeft),
            };
            let tr = &mut p.rows[ti as usize];
            tr.shape = Shape::Move;
            tr.why = why;
            tr.proposed = act;
            let sr = &mut p.rows[si as usize];
            sr.shape = Shape::MovedAway;
            sr.why = why;
            sr.proposed = Action::Skip;
            p.partner.insert(ti, si);
            p.partner.insert(si, ti);
        }
    }
}

/// What a sync would do, counted (files; folders handled whole count their files).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Totals {
    pub to_right: u64,
    pub to_right_bytes: u64,
    pub to_left: u64,
    pub to_left_bytes: u64,
    pub remove_left: u64,
    pub remove_right: u64,
    /// Files a copy replaces (the old one goes to old versions).
    pub replace_left: u64,
    pub replace_right: u64,
    /// Moves, and renames that only change the letter case.
    pub moves: u64,
    pub keep_both: u64,
    /// Conflicts nobody chose for yet (skipped).
    pub conflicts: u64,
    pub same: u64,
    pub skipped: u64,
}

impl Totals {
    pub fn changes(&self) -> u64 {
        self.to_right + self.to_left + self.remove_left + self.remove_right + self.moves
    }
}

/// The safety stop: a sync that would remove or replace more than this many files of a side,
/// or more than this share of a side's files, asks once more before it runs.
pub const MAX_FILES: u64 = 500;
pub const MAX_PERCENT: u64 = 25;
/// In a side of fewer files than this the share does not count: in a folder of 12 files,
/// editing 4 is a third of it and a normal afternoon.
pub const PERCENT_FLOOR: u64 = 20;

/// What the safety stop found, per side: (removed, replaced) when that side is over the limit.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Hold {
    pub left: Option<(u64, u64)>,
    pub right: Option<(u64, u64)>,
}

impl Hold {
    /// `now` holds at no more than this on each side (a side that did not hold here must not
    /// hold in `now`).
    pub fn covers(&self, now: &Hold) -> bool {
        let within = |bound: Option<(u64, u64)>, now: Option<(u64, u64)>| match (bound, now) {
            (_, None) => true,
            (None, Some(_)) => false,
            (Some(b), Some(n)) => n.0 <= b.0 && n.1 <= b.1,
        };
        within(self.left, now.left) && within(self.right, now.right)
    }
}

impl Plan {
    /// Keep only the old records a sync may still need: those of rows that can end "not done"
    /// (anything but the same: kept as they were), and everything below a row left alone. A
    /// same row is recorded afresh from what the compare saw, reached or not, so 100 000
    /// unchanged files hold no old records at all.
    fn compact_old(&mut self) {
        let old = std::mem::take(&mut self.old);
        let mut kept = old.empty_like();
        for i in 0..self.rows.len() {
            let r = &self.rows[i];
            if r.rec == NONE {
                continue;
            }
            if r.proposed == Action::Same && !r.keep_below && r.shape != Shape::MovedAway {
                self.rows[i].rec = NONE;
                continue;
            }
            let below = if r.keep_below { old.under(&old.recs[r.rec as usize].rel) } else { Vec::new() };
            let k = kept.push(old.recs[r.rec as usize].clone());
            self.rows[i].rec = k;
            for b in below {
                kept.push(old.recs[b as usize].clone());
            }
        }
        self.old = kept;
    }

    /// A row's path from the pair's folders (the left's names; the right's where only it has it).
    pub fn rel(&self, i: usize) -> String {
        let mut parts: Vec<&str> = Vec::new();
        let mut j = i as u32;
        while j != NONE {
            let r = &self.rows[j as usize];
            parts.push(&r.name);
            j = r.parent;
        }
        parts.reverse();
        parts.join("\\")
    }

    /// The rows below a folder row (its contiguous run of deeper rows).
    pub fn below(&self, i: usize) -> std::ops::Range<usize> {
        let d = self.rows[i].depth;
        let mut j = i + 1;
        while j < self.rows.len() && self.rows[j].depth > d {
            j += 1;
        }
        i + 1..j
    }

    /// What can be chosen for a row, in the order Space cycles through. Empty: nothing.
    pub fn legal(&self, i: usize) -> Vec<Action> {
        use Action::*;
        let r = &self.rows[i];
        match r.shape {
            Shape::FileBoth if r.proposed == Same => vec![],
            Shape::FileBoth => vec![CopyRight, CopyLeft, KeepBoth, Skip],
            Shape::LeftOnly => vec![CopyRight, RemoveLeft, Skip],
            Shape::RightOnly => vec![CopyLeft, RemoveRight, Skip],
            Shape::Clash => vec![CopyRight, CopyLeft, Skip],
            Shape::Move => vec![r.proposed, Skip],
            Shape::DirBoth | Shape::MovedAway | Shape::Special => vec![],
        }
    }

    fn choose(&mut self, i: usize, a: Action) {
        let r = &mut self.rows[i];
        r.chosen = (a != r.proposed).then_some(a);
    }

    /// Choose `a` for a row; a folder's choice goes to everything inside it that can take it.
    pub fn set(&mut self, i: usize, a: Action) -> bool {
        if !self.legal(i).contains(&a) {
            return false;
        }
        self.choose(i, a);
        if self.rows[i].dir {
            for j in self.below(i) {
                if self.legal(j).contains(&a) {
                    self.choose(j, a);
                }
            }
        }
        self.refresh();
        true
    }

    /// Everything inside a folder: `a` where it can be chosen, or (None) back as proposed.
    pub fn set_inside(&mut self, i: usize, a: Option<Action>) {
        for j in self.below(i) {
            match a {
                None => self.rows[j].chosen = None,
                Some(a) if self.legal(j).contains(&a) => self.choose(j, a),
                Some(_) => {}
            }
        }
        self.refresh();
    }

    /// Back to what was proposed (a folder: and everything inside it).
    pub fn reset(&mut self, i: usize) {
        self.rows[i].chosen = None;
        if self.rows[i].dir {
            for j in self.below(i) {
                self.rows[j].chosen = None;
            }
        }
        self.refresh();
    }

    /// The next choice in the row's list (Space).
    pub fn cycle(&mut self, i: usize) -> bool {
        let legal = self.legal(i);
        if legal.is_empty() {
            return false;
        }
        let now = self.rows[i].own();
        let next = legal.iter().position(|&a| a == now).map(|k| legal[(k + 1) % legal.len()]).unwrap_or(legal[0]);
        self.set(i, next)
    }

    /// Work out each row's effective action: a file's is its own; a moved file's old place goes
    /// with its move; a folder only on one side is made on the other when anything inside is
    /// copied or moved there (an empty one when chosen), and removed only when everything inside
    /// it is removed too.
    pub fn refresh(&mut self) {
        let n = self.rows.len();
        for r in self.rows.iter_mut().filter(|r| !r.dir) {
            r.effective = if r.shape == Shape::Special { Action::Skip } else { r.own() };
        }
        for i in 0..n {
            if self.rows[i].shape == Shape::MovedAway {
                let t = self.partner[&(i as u32)] as usize;
                self.rows[i].effective = match self.rows[t].effective {
                    Action::MoveRight => Action::RemoveRight,
                    Action::MoveLeft => Action::RemoveLeft,
                    _ => Action::Skip,
                };
            }
        }
        #[derive(Clone, Copy)]
        struct Agg {
            any: bool,
            writes_l: bool,
            writes_r: bool,
            all_rm_l: bool,
            all_rm_r: bool,
        }
        let mut agg = vec![Agg { any: false, writes_l: false, writes_r: false, all_rm_l: true, all_rm_r: true }; n];
        for i in (0..n).rev() {
            if self.rows[i].dir {
                let a = agg[i];
                let r = &mut self.rows[i];
                r.effective = match (r.shape, r.own()) {
                    (Shape::LeftOnly, _) if a.writes_r => Action::CopyRight,
                    (Shape::LeftOnly, Action::RemoveLeft) if !a.all_rm_l => Action::Skip,
                    (Shape::LeftOnly, Action::CopyRight) if a.any => Action::Skip,
                    (Shape::RightOnly, _) if a.writes_l => Action::CopyLeft,
                    (Shape::RightOnly, Action::RemoveRight) if !a.all_rm_r => Action::Skip,
                    (Shape::RightOnly, Action::CopyLeft) if a.any => Action::Skip,
                    (Shape::LeftOnly | Shape::RightOnly, own) => own,
                    _ => Action::Same,
                };
            }
            let (e, parent) = (self.rows[i].effective, self.rows[i].parent);
            if parent != NONE {
                let a = &mut agg[parent as usize];
                a.any = true;
                a.writes_l |= e.writes(Side::Left);
                a.writes_r |= e.writes(Side::Right);
                a.all_rm_l &= e == Action::RemoveLeft;
                a.all_rm_r &= e == Action::RemoveRight;
            }
        }
    }

    /// Files (and bytes) of a row's entry on a side: 1 for a file, the count for a folder
    /// handled whole.
    pub fn files_of(&self, i: usize, side: Side) -> (u64, u64) {
        match self.rows[i].ent(side) {
            Some(e) if e.kind == Kind::Dir => self.counts.get(&(i as u32)).copied().unwrap_or((0, 0)),
            Some(e) => (1, e.size),
            None => (0, 0),
        }
    }

    /// Files that leave a side when a row's entry there is removed or replaced: 1 for a file, a
    /// folder's files including the online-only ones (set aside whole, they go along).
    pub fn leaving(&self, i: usize, side: Side) -> u64 {
        let online = match self.rows[i].ent(side) {
            Some(e) if e.kind == Kind::Dir => self.online.get(&(i as u32)).copied().unwrap_or(0),
            _ => 0,
        };
        self.files_of(i, side).0 + online
    }

    pub fn totals(&self) -> Totals {
        let mut t = Totals::default();
        for (i, r) in self.rows.iter().enumerate() {
            if r.dir || r.shape == Shape::MovedAway {
                continue;
            }
            match r.effective {
                Action::CopyRight | Action::CopyLeft => {
                    let to = if r.effective == Action::CopyRight { Side::Right } else { Side::Left };
                    let (f, b) = self.files_of(i, to.other());
                    let gone = self.leaving(i, to);
                    let (n, bytes, rm, rep) = match to {
                        Side::Right => (&mut t.to_right, &mut t.to_right_bytes, &mut t.remove_right, &mut t.replace_right),
                        Side::Left => (&mut t.to_left, &mut t.to_left_bytes, &mut t.remove_left, &mut t.replace_left),
                    };
                    *n += f;
                    *bytes += b;
                    if r.shape == Shape::Clash {
                        *rm += gone;
                    } else if gone > 0 {
                        *rep += 1;
                    }
                }
                Action::RemoveLeft => t.remove_left += self.leaving(i, Side::Left),
                Action::RemoveRight => t.remove_right += self.leaving(i, Side::Right),
                Action::MoveRight | Action::MoveLeft => t.moves += 1,
                Action::KeepBoth => {
                    t.keep_both += 1;
                    t.to_right += 1;
                    t.to_left += 1;
                    t.to_right_bytes += self.files_of(i, Side::Left).1;
                    t.to_left_bytes += self.files_of(i, Side::Right).1;
                }
                Action::Skip if r.conflict && r.chosen.is_none() => t.conflicts += 1,
                Action::Skip => t.skipped += 1,
                // A letter-case rename is a change too (a move in place).
                Action::Same if r.case_fix.is_some() => t.moves += 1,
                Action::Same => t.same += 1,
            }
        }
        // A folder's letter-case rename (folders are not counted above).
        t.moves += self.rows.iter().filter(|r| r.dir && r.case_fix.is_some() && r.effective == Action::Same).count() as u64;
        t
    }

    /// The files and bytes a row adds to the progress's totals (as `totals` counts them: a
    /// folder handled whole counts its files, a clash also the loser's, a letter-case rename 1).
    pub fn work_of(&self, i: usize) -> (u64, u64) {
        let r = &self.rows[i];
        if r.shape == Shape::MovedAway {
            return (0, 0);
        }
        if r.dir {
            return ((r.case_fix.is_some() && r.effective == Action::Same) as u64, 0);
        }
        match r.effective {
            Action::CopyRight | Action::CopyLeft => {
                let to = if r.effective == Action::CopyRight { Side::Right } else { Side::Left };
                let (f, b) = self.files_of(i, to.other());
                let gone = if r.shape == Shape::Clash { self.leaving(i, to) } else { 0 };
                (f + gone, b)
            }
            Action::RemoveLeft => (self.leaving(i, Side::Left), 0),
            Action::RemoveRight => (self.leaving(i, Side::Right), 0),
            Action::MoveRight | Action::MoveLeft => (1, 0),
            Action::KeepBoth => (2, self.files_of(i, Side::Left).1 + self.files_of(i, Side::Right).1),
            Action::Same if r.case_fix.is_some() => (1, 0),
            Action::Same | Action::Skip => (0, 0),
        }
    }

    /// Is there anything for Sync to do? The totals count files; this also sees a folder made
    /// or removed on its own (an empty one chosen) and letter-case renames.
    pub fn has_work(&self) -> bool {
        self.rows.iter().any(|r| r.shape != Shape::MovedAway && r.effective != Action::Skip && (r.effective != Action::Same || r.case_fix.is_some()))
    }

    /// The safety stop's verdict: None to go on.
    pub fn check(&self) -> Option<Hold> {
        let t = self.totals();
        let over = |remove: u64, replace: u64, files: u64, other_files: u64| {
            let n = remove + replace;
            // A side that is suddenly empty (an unmounted share, a wiped folder) empties the
            // other: always worth a question, however small.
            n > MAX_FILES || (files >= PERCENT_FLOOR && n * 100 > MAX_PERCENT * files) || (other_files == 0 && remove > 0)
        };
        let h = Hold {
            left: over(t.remove_left, t.replace_left, self.left_files, self.right_files).then_some((t.remove_left, t.replace_left)),
            right: over(t.remove_right, t.replace_right, self.right_files, self.left_files).then_some((t.remove_right, t.replace_right)),
        };
        (h.left.is_some() || h.right.is_some()).then_some(h)
    }

    /// The rows the table shows (a moved file's old place is part of its move).
    pub fn shown(&self, i: usize) -> bool {
        self.rows[i].shape != Shape::MovedAway
    }
}
