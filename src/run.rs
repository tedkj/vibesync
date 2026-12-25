//! Compare and sync, each on a worker thread.
//!
//! `compare` looks at both folders (and, two-way, the last-sync state) and makes the plan.
//! `sync` carries out a plan: every step first checks that what it touches is still as the
//! compare saw it ("changed since the compare" otherwise, left alone), copies go through a temp
//! name and only then take the old file's place, whatever is replaced or removed goes to that
//! side's old versions first, and the last-sync state is written at the end for what was done.
//!
//! Order: letter-case renames, new folders, copies, moves and "keep both" in tree order; then
//! the removals, deepest first. A cancelled sync has removed as little as possible.

use crate::copy::{self, Stat, describe, is_cancelled, is_disk_full, is_locked};
use crate::exclude::{Exclusions, fold};
use crate::format::{count, files};
use crate::pair::{self, Last, Outcome, Pair};
use crate::plan::{self, Action, Bytes, Compare, Ent, Hold, Item, Kind, Meta, Mode, NoBytes, Options, Plan, Shape, Side, Tree};
use crate::held::{self, leaf};
use crate::scan::{FsTree, Pinned, at, is_dir, long, pin, pin_parents, reachable};
use crate::state::{self, NONE, Rec, State};
use crate::time::Zone;
use crate::versions;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicI32, AtomicU8, Ordering};
use std::sync::{Arc, Mutex};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Phase {
    #[default]
    Starting,
    Comparing,
    /// Reading both files of a pair (the content compare).
    Reading,
    Syncing,
    Removing,
    Tidying,
}

/// What the window shows of work in progress (read by the UI thread every few hundred ms).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Live {
    pub phase: Phase,
    /// Entries listed so far (comparing).
    pub scanned: u64,
    pub files_done: u64,
    pub files_total: u64,
    pub bytes_done: u64,
    pub bytes_total: u64,
    /// The file being worked on.
    pub current: String,
    /// When the copying began (for the speed and the time left).
    pub started: Option<std::time::Instant>,
}

/// Test hooks: called before each step (with its path), and from inside a copy's progress.
pub type Hook = Box<dyn Fn(&str) + Send + Sync>;

/// Asked right before a step acts (with its path): true goes on; false leaves THIS step as
/// "changed since the compare" and goes on with the next. The window sets none (VibeSync-cli.exe
/// checks a row's file ids and the sides' own folders there).
pub type StepCheck = Box<dyn Fn(&str) -> bool + Send + Sync>;

/// Shared between the work and the app: cancel, and the live numbers.
#[derive(Default)]
pub struct Control {
    pub cancel: Arc<AtomicI32>,
    pub live: Mutex<Live>,
    pub before_step: Option<Hook>,
    pub during_copy: Option<Hook>,
    /// See `StepCheck`; None (the window): every step goes on as before.
    pub check_step: Option<StepCheck>,
    /// Set (by whoever holds the Control) when the sync's sides can no longer be trusted to be the
    /// folders it began with: the state is then not saved and no marker stamped (the next compare
    /// is a first sync). Never set by the window.
    pub no_state: Arc<std::sync::atomic::AtomicBool>,
}

impl Control {
    pub fn cancel(&self) {
        self.cancel.store(1, Ordering::Relaxed);
    }

    pub fn cancelled(&self) -> bool {
        self.cancel.load(Ordering::Relaxed) != 0
    }

    pub fn snapshot(&self) -> Live {
        self.live.lock().unwrap().clone()
    }

    fn set(&self, f: impl FnOnce(&mut Live)) {
        f(&mut self.live.lock().unwrap());
    }
}

// ---------- compare ----------

/// Lists like `FsTree`, counting what it sees, and gives up once the work is cancelled.
struct Counting<'a> {
    inner: FsTree,
    ctl: &'a Control,
}

impl Tree for Counting<'_> {
    fn list(&self, rel: &str) -> std::io::Result<Vec<Item>> {
        if self.ctl.cancelled() {
            return Err(std::io::Error::from_raw_os_error(copy::ERROR_REQUEST_ABORTED));
        }
        let v = self.inner.list(rel)?;
        self.ctl.set(|l| l.scanned += v.len() as u64);
        Ok(v)
    }
}

/// The content compare on disk.
struct FsBytes<'a> {
    left: &'a Path,
    right: &'a Path,
    ctl: &'a Control,
}

impl Bytes for FsBytes<'_> {
    fn same(&self, rel: &str) -> std::io::Result<bool> {
        let base = self.ctl.snapshot().bytes_done;
        self.ctl.set(|l| {
            l.phase = Phase::Reading;
            l.current = rel.to_string();
        });
        let r = copy::same_content(&at(self.left, rel), &at(self.right, rel), &self.ctl.cancel, &|n| self.ctl.set(|l| l.bytes_done = base + n));
        self.ctl.set(|l| {
            l.phase = Phase::Comparing;
            l.files_done += 1;
        });
        r
    }
}

pub struct Compared {
    pub plan: Plan,
    /// Things worth saying about the compare (a state that was not used, and why).
    pub notes: Vec<String>,
    /// The state file's generation when the compare read it (0: none): the sync refuses if it
    /// changed since (another window synced the pair meanwhile).
    pub generation: u64,
    /// A side that is empty with its VibeSync folder gone too, though this pair was synced with
    /// files before (two-way): planned as a first sync (everything copied back into it), but the
    /// window asks before it syncs, as for a side that is suddenly empty.
    pub emptied: Option<Side>,
}

fn side_missing(side: Side, root: &Path) -> String {
    side_missing_known(side, root, reachable(root))
}

/// `side_missing`, with whether the side's drive or share is there already asked (once: a share
/// that does not answer takes the SMB timeout).
fn side_missing_known(side: Side, root: &Path, connected: bool) -> String {
    let w = if side == Side::Left { "left" } else { "right" };
    if connected { format!("Cannot find the {w} folder {} (moved or deleted?).", root.display()) } else { format!("{} is not connected right now (the {w} folder).", crate::scan::root_of(root).display()) }
}

/// Make the plan for a pair. `data`: the pair's own folder (its state); `place`: where this copy
/// keeps its files (no side may be among them) and its drive, for a state kept as `?:\...`.
pub fn compare(p: &Pair, data: &Path, place: &pair::Place, ctl: &Control) -> Result<Compared, String> {
    ctl.set(|l| *l = Live { phase: Phase::Comparing, ..Live::default() });
    for side in [Side::Left, Side::Right] {
        if !is_dir(p.root(side)) {
            return Err(side_missing(side, p.root(side)));
        }
    }
    // Checked again here (a pair saved before the pair dialog looked, a junction made since): a
    // folder synced into itself would nest one level deeper at every sync.
    // A folder a new pair could not use (a pair saved before that rule) is said, never refused.
    let off = pair::Off::for_this_pc(place.own.clone());
    let pr = pair::probe(&p.left, &p.right, &off);
    if let Some(why) = if pr.one_folder { Some(pair::ONE_FOLDER.to_string()) } else { pr.nested.map(pair::nested_error) } {
        return Err(format!("{why} Nothing was compared; change the pair's folders."));
    }
    // A lock file a power cut left in the pair's own folder reads as a sync under way (to the
    // command line, for good) until something opens it, and a sync, which would, is never offered
    // for a pair with nothing to sync: every compare frees it. Never in a copy that writes nothing.
    if !place.read_only {
        pair::clear_stale_lock(data);
    }
    let path = state::path(data);
    let mut notes = Vec::new();
    for (i, side) in [Side::Left, Side::Right].into_iter().enumerate() {
        if let Some(k) = off.kept(p.root(side)).or(pr.off[i]) {
            notes.push(k.warning(side));
        }
    }
    let mut st = None;
    // The generation the sync will check: the very state this compare read (one way, the file
    // as it is: a one-way plan does not use it, but a two-way sync in between still counts).
    let mut generation = None;
    // The state says this pair synced files with these folders before (one memory of it; the
    // last result and the markers are the others: `synced_before`).
    let mut state_says = false;
    if p.mode == Mode::TwoWay {
        match state::load_with(&path, 10, !place.read_only) {
            Err(e) => return Err(format!("Cannot read the last-sync state ({}): {}. Nothing was compared; try again.", path.display(), describe(&e))),
            Ok(state::Loaded::None) => {}
            Ok(state::Loaded::Damaged(msg)) => notes.push(msg),
            Ok(state::Loaded::Some(s)) => {
                generation = Some(s.generation);
                state_says = s.is_of(&p.id, &p.left, &p.right, place.drive) && !s.is_empty();
                // A marker that cannot be read right now is unknown: no compare, never "missing".
                let mut matches = [true, true];
                if s.is_of(&p.id, &p.left, &p.right, place.drive) {
                    for (k, sd) in [Side::Left, Side::Right].into_iter().enumerate() {
                        match pair::marker_matches(p.root(sd), &p.id, sd, s.generation) {
                            Ok(m) => matches[k] = m,
                            Err(e) => {
                                let w = if sd == Side::Left { "left" } else { "right" };
                                return Err(format!("Cannot read the {w} folder's VibeSync marker ({}): {}. Nothing was compared; try again.", pair::marker_path(p.root(sd), &p.id).display(), describe(&e)));
                            }
                        }
                    }
                }
                if !s.is_of(&p.id, &p.left, &p.right, place.drive) {
                    notes.push("The pair's folders changed since its last sync, so this is compared as a first sync: nothing is removed.".into());
                } else if let Some(side) = [Side::Left, Side::Right].into_iter().zip(matches).find(|(_, m)| !m).map(|(sd, _)| sd) {
                    let w = if side == Side::Left { "left" } else { "right" };
                    notes.push(format!(
                        "The {w} folder is not as this pair last synced it (its VibeSync marker is missing or from another sync: another drive, an older copy, a restore), so this is compared as a first sync: nothing is removed."
                    ));
                } else {
                    st = Some(s);
                }
            }
        }
    }
    let generation = match generation {
        Some(g) => g,
        None => state::gen_on_disk(&path).map_err(|e| format!("Cannot read the last-sync state: {}.", describe(&e)))?,
    };
    let ex = Exclusions::new(&p.exclusions);
    let opt = Options { mode: p.mode, compare: p.compare, exclusions: &ex };
    let (l, r) = (Counting { inner: FsTree::new(&p.left), ctl }, Counting { inner: FsTree::new(&p.right), ctl });
    let plan = match p.compare {
        Compare::Time => plan::plan(&l, &r, st, &opt, &NoBytes),
        Compare::Content => plan::plan(&l, &r, st, &opt, &FsBytes { left: &p.left, right: &p.right, ctl }),
    };
    if ctl.cancelled() {
        return Err("Cancelled; nothing was compared.".into());
    }
    if let Some(e) = &plan.root_error {
        return Err(e.clone());
    }
    // A side that holds no file VibeSync would sync, planned as a first sync (no state used) while
    // the pair is known to have synced before: emptied together with its VibeSync folder, or its
    // state lost. Said as it is, instead of the first-sync note, and asked about at Sync.
    let emptied = (p.mode == Mode::TwoWay).then(|| emptied_side(&plan, synced_before(p, data, state_says, !place.read_only, place.drive))).flatten().map(|(sd, _)| sd);
    if let Some(sd) = emptied {
        let w = if sd == Side::Left { "left" } else { "right" };
        notes.retain(|n| !n.starts_with(&format!("The {w} folder is not as this pair last synced it")));
        notes.push(emptied_text(sd, copies_into(&plan, sd)));
    }
    if p.from_another_pc(place.machine.as_deref()) {
        notes.push(pair::FROM_ANOTHER_PC.into());
    }
    Ok(Compared { plan, notes, generation, emptied })
}

/// Whether the pair is known to have synced before, by any of its memories: its last-sync state
/// (`state_says`), its last result (`last.json`), or this pair's marker on either side
/// (the state or the pair's own folder may be gone, a marker zeroed by a killed
/// sync). A new pair has none of them; a last result of other folders, or from before the pair's
/// folders changed, is no memory (`Last::is_of`). `keep_aside`: whether a damaged last result is
/// kept aside (never by a copy that writes nothing). `drive`: a portable copy's drive
/// (`State::is_of`).
pub fn synced_before(p: &Pair, data: &Path, state_says: bool, keep_aside: bool, drive: Option<char>) -> bool {
    state_says || matches!(pair::read_last_with(data, keep_aside), Ok(Some(l)) if l.is_of(p, drive, || pair::state_is_of(p, data, drive))) || [Side::Left, Side::Right].iter().any(|&s| pair::marker_bytes(p.root(s), &p.id).is_some_and(|b| marker_remembers(p, s, &b)))
}

/// Whether this marker's bytes remember a sync of pair `p` on `side`: this pair's and
/// side's, of a sync that finished (generation not 0: a sync killed before it ended leaves 0, and
/// a first sync killed so never synced), and written in or after the second the pair's sync was
/// last forgotten (a sync finishing in the same second as the edit counts), and not
/// of the generation that was forgotten then (`Pair::forgotten_gen`: the old sync's marker in the
/// side that stayed, whatever second it was written in) on
/// purpose (`Pair::forgotten`: its folders changed, so a marker left in the side that stayed is no
/// memory).
pub fn marker_remembers(p: &Pair, side: Side, bytes: &[u8]) -> bool {
    let word = if side == Side::Left { "left" } else { "right" };
    serde_json::from_slice::<pair::Marker>(bytes).is_ok_and(|m| m.pair == p.id && m.side == word && m.generation != 0 && m.created >= p.forgotten && (p.forgotten == 0 || m.generation != p.forgotten_gen))
}

/// The files the plan copies into `side` (what the person would get back there).
pub fn copies_into(plan: &Plan, side: Side) -> u64 {
    let t = plan.totals();
    if side == Side::Left { t.to_left } else { t.to_right }
}

/// The side a two-way first-sync plan copies into while it holds no file VibeSync would sync, when
/// the pair synced before (`synced_before`): the window asks, the command line holds the plan
/// (`side_emptied`). None for a plan made against the state, and for a side nothing is copied into.
pub fn emptied_side(plan: &Plan, synced_before: bool) -> Option<(Side, u64)> {
    if plan.stateful || !synced_before {
        return None;
    }
    [(Side::Left, plan.left_files), (Side::Right, plan.right_files)].into_iter().map(|(s, f)| (s, f, copies_into(plan, s))).find(|&(_, files, copies)| files == 0 && copies > 0).map(|(s, _, c)| (s, c))
}

/// What is said of a side emptied together with its VibeSync folder (`Compared::emptied`), in the
/// words the window has for a side that is suddenly empty: `copies`, what the plan copies back.
pub fn emptied_text(side: Side, copies: u64) -> String {
    let w = if side == Side::Left { "left" } else { "right" };
    format!("The {w} folder holds no file VibeSync would sync, though this pair was synced before (emptied, its VibeSync marker is missing or not this sync's, or another, empty drive): this sync would copy {} back into it.", files(copies))
}

// ---------- sync ----------

/// What a sync did with each row.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum Done {
    /// Not reached (yet, or ever: a cancel, a stop).
    Pending = 0,
    Done = 1,
    Failed = 2,
    /// Left as it was on purpose (skipped, or changed since the compare).
    Left = 3,
}

/// Each row's outcome, written by the sync as it goes and read by the window meanwhile.
pub struct Outcomes {
    done: Vec<AtomicU8>,
    why: Mutex<HashMap<u32, String>>,
}

impl Outcomes {
    pub fn new(n: usize) -> Outcomes {
        Outcomes { done: (0..n).map(|_| AtomicU8::new(0)).collect(), why: Mutex::default() }
    }

    pub fn get(&self, i: usize) -> Done {
        match self.done.get(i).map(|d| d.load(Ordering::Relaxed)) {
            Some(1) => Done::Done,
            Some(2) => Done::Failed,
            Some(3) => Done::Left,
            _ => Done::Pending,
        }
    }

    pub fn why(&self, i: usize) -> Option<String> {
        self.why.lock().unwrap().get(&(i as u32)).cloned()
    }

    fn set(&self, i: usize, d: Done, why: Option<String>) {
        self.done[i].store(d as u8, Ordering::Relaxed);
        if let Some(w) = why {
            self.why.lock().unwrap().insert(i as u32, w);
        }
    }
}

pub struct Request<'a> {
    pub pair: &'a Pair,
    pub plan: &'a Plan,
    /// The pair's own folder (state, last result, lock).
    pub data: &'a Path,
    /// The state's generation the compare saw.
    pub generation: u64,
    pub zone: &'a dyn Zone,
    /// Unix seconds (the old versions' folder is named by it).
    pub now: i64,
    /// The safety stop's numbers the person said "sync anyway" to (the window's question, the
    /// command line's --sync-anyway); None: nothing. A plan the safety stop holds at more than
    /// that is refused before anything is written, whoever calls the engine.
    pub anyway: Option<Hold>,
    /// A portable copy's drive: the state keeps a side on it as `?:\...` (`State::new`).
    pub drive: Option<char>,
    /// pairs.json, read again under the pair's lock: a pair whose folders or sync settings differ from what this
    /// sync was asked for there, or that is not in it, was changed elsewhere and is refused; a
    /// list that is missing or cannot tell syncs as before. None: not looked at (a list kept in
    /// memory only, or this pair's own change not saved yet).
    pub pairs: Option<&'a Path>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Report {
    pub outcome: Outcome,
    /// One line for the result bar and the list of pairs.
    pub message: String,
    pub copied_right: u64,
    pub copied_left: u64,
    pub removed_left: u64,
    pub removed_right: u64,
    pub moved: u64,
    /// Folders made or removed as rows of their own (a folder handled whole counts once).
    pub folders_made: u64,
    pub folders_removed: u64,
    pub bytes: u64,
    /// Path and reason, for every file that could not be synced.
    pub failures: Vec<(String, String)>,
    /// The old versions folders this sync filled (one per side at most).
    pub versions: Vec<PathBuf>,
    /// The sync started (both folders there, the pair not busy elsewhere): things may have changed.
    pub started: bool,
    pub state_saved: bool,
    /// Why it did not start, as a reason (None: it started). The window shows `message`; a caller
    /// that acts on the reason (the command line) reads this, never the sentence.
    pub refused: Option<Refused>,
    /// What stopped a sync that had started, when a side went away or the disk filled (the two
    /// ways `outcome` is Failed after the start). A caller that acts on the reason reads this:
    /// the folders may look different again by the time the report is read.
    pub halted: Option<Halted>,
}

/// Why a started sync stopped with `Outcome::Failed` (`Report::halted`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Halted {
    /// This side's folder went away during the sync.
    Lost(Side),
    /// The disk a file was going to filled.
    Full,
}

/// Why a sync refused to start, nothing changed (`Report::refused`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Refused {
    /// A side's folder is not there; `connected`: its drive or share is (the folder alone is
    /// gone), else that is not there either.
    SideMissing { side: Side, connected: bool },
    /// Another VibeSync is syncing this pair (its lock is held).
    Busy,
    /// The pair's lock could not be taken for another reason (its folder could not be made).
    Lock,
    /// The pair was synced by another VibeSync since this compare (the state's generation).
    SyncedSince,
    /// The pair's folders or sync settings were changed, or the pair removed, in pairs.json since this compare
    /// (`Request::pairs`).
    PairChanged,
    /// The last-sync state could not be read.
    StateUnreadable,
    /// A side is not the folder the compare matched against the state (its marker).
    NotCompared(Side),
    /// A side's marker could not be read.
    MarkerUnreadable(Side),
    /// A side's marker could not be written.
    CannotWrite(Side),
    /// The safety stop holds the plan, and nobody said "sync anyway" to that much (`Request::anyway`).
    SafetyStop(Hold),
}

#[derive(Debug, PartialEq)]
enum Stop {
    Cancelled,
    Lost(Side),
    Full(String),
}

/// Carry out `req.plan` (its rows' effective actions).
pub fn sync(req: &Request, ctl: &Control, out: &Outcomes) -> Report {
    let p = req.pair;
    let mut rep = Report::default();
    let refuse = |rep: &mut Report, msg: String, why: Refused| {
        rep.outcome = Outcome::Failed;
        rep.message = msg;
        rep.refused = Some(why);
    };
    ctl.set(|l| *l = Live { phase: Phase::Starting, ..Live::default() });
    // The safety stop, in the engine itself: the window and the command line ask first, but a plan
    // it holds never runs on a caller's word alone.
    if let Some(now) = req.plan.check()
        && !req.anyway.is_some_and(|a| a.covers(&now))
    {
        refuse(&mut rep, "The safety stop holds this sync: it would remove or replace a large share of a folder's files. Nothing was changed; check the preview and choose Sync anyway if it is right.".into(), Refused::SafetyStop(now));
        return rep;
    }
    for side in [Side::Left, Side::Right] {
        if !is_dir(p.root(side)) {
            let connected = reachable(p.root(side));
            refuse(&mut rep, format!("{} Nothing was changed.", side_missing_known(side, p.root(side), connected)), Refused::SideMissing { side, connected });
            return rep;
        }
    }
    // The pair's own data folder (its lock, state, last result) held as itself for the whole sync
    // (as the command line's `hold_data`): made where missing, nothing above it
    // can be swapped while it is held, and a link at it or in it refuses the sync before anything
    // is written. A data folder the guard does not hold (on a share, say) is used as before.
    let _data = match hold_data(req.data) {
        Ok(h) => h,
        Err(msg) => {
            refuse(&mut rep, msg, Refused::Lock);
            return rep;
        }
    };
    let _lock = match pair::try_lock(req.data) {
        Ok(l) => l,
        Err((busy, e)) => {
            refuse(&mut rep, e, if busy { Refused::Busy } else { Refused::Lock });
            return rep;
        }
    };
    // A change while planning need not change a row: the old retention could still prune
    // versions the person just chose to keep. A list that cannot tell still syncs as before.
    if let Some(list) = req.pairs
        && let Ok(saved) = pair::saved_pair(list, &p.id, req.drive)
        && !saved.as_ref().is_some_and(|now| {
            now.same_sync_settings(p) && fold(&now.left.to_string_lossy()) == fold(&p.left.to_string_lossy()) && fold(&now.right.to_string_lossy()) == fold(&p.right.to_string_lossy())
        })
    {
        let msg = match saved {
            Some(_) => "This pair was changed in VibeSync-cli or another VibeSync window since this window read it, so nothing was synced. Compare again.",
            None => "This pair was removed in VibeSync-cli or another VibeSync window since this window read it, so nothing was synced.",
        };
        refuse(&mut rep, msg.into(), Refused::PairChanged);
        return rep;
    }
    let state_path = state::path(req.data);
    match state::gen_on_disk(&state_path) {
        Ok(g) if g == req.generation => {}
        // The state the compare read was of the pair's old folders (so the plan did not use it) and
        // went with this pair's own edit, whose save landed after the compare: nobody synced since.
        Ok(0) if req.generation == p.forgotten_gen && !req.plan.stateful => {}
        Ok(_) => {
            refuse(&mut rep, "This pair was synced from another VibeSync window since this compare. Compare again; nothing was changed.".into(), Refused::SyncedSince);
            return rep;
        }
        Err(e) => {
            refuse(&mut rep, format!("Cannot read the last-sync state: {}. Nothing was changed.", describe(&e)), Refused::StateUnreadable);
            return rep;
        }
    }
    // The sides must still be the folders the compare matched against the state (a stick
    // swapped since the compare is not).
    if req.plan.stateful {
        for side in [Side::Left, Side::Right] {
            let w = if side == Side::Left { "left" } else { "right" };
            match pair::marker_matches(p.root(side), &p.id, side, req.generation) {
                Ok(true) => {}
                Ok(false) => {
                    refuse(&mut rep, format!("The {w} folder is not the one compared (another drive?). Compare again; nothing was changed."), Refused::NotCompared(side));
                    return rep;
                }
                // Unknown, said as unknown (still refused: nothing is changed on a guess).
                Err(e) => {
                    refuse(&mut rep, format!("Cannot read the {w} folder's VibeSync marker: {}. Nothing was changed; try again.", describe(&e)), Refused::MarkerUnreadable(side));
                    return rep;
                }
            }
        }
    }
    // The markers say "no state matches" while the sync runs (generation 0, with this sync's
    // nonce): a sync that dies halfway leaves a first sync behind, never an old state that the
    // folder does not match; and only the folder this sync zeroed is stamped at the end. One way,
    // the left (never written) is left alone: a read-only source still syncs.
    let nonce = state::new_gen();
    let sides: &[Side] = if p.mode == Mode::TwoWay { &[Side::Left, Side::Right] } else { &[Side::Right] };
    // Each zeroed side's marker as it was, and which file this sync wrote there (only
    // that very file is put back or stamped over).
    let mut zeroed: Vec<(Side, Option<Vec<u8>>, crate::held::Ident)> = Vec::new();
    for &side in sides {
        let before = pair::marker_bytes(p.root(side), &p.id);
        match pair::write_marker(p.root(side), &p.id, side, 0, nonce, req.now, None) {
            Ok(ours) => zeroed.push((side, before, ours)),
            Err(e) => {
                let mut left = String::new();
                for (s, b, ours) in &zeroed {
                    if let Err(e) = pair::restore_marker(p.root(*s), &p.id, b.as_deref(), ours)
                        && crate::held::refused(&e)
                    {
                        left = format!(" The marker in {} was left as found: {}.", p.root(*s).display(), describe(&e));
                    }
                }
                refuse(&mut rep, format!("Cannot write to {}: {}. Nothing was changed.{left}", p.root(side).display(), describe(&e)), Refused::CannotWrite(side));
                return rep;
            }
        }
    }
    rep.started = true;
    // Claimed on the sides this sync zeroed (never the one-way source, which stays unwritten).
    let claim: Vec<&Path> = sides.iter().map(|&s| p.root(s)).collect();
    let look: Vec<&Path> = [Side::Left, Side::Right].into_iter().filter(|s| !sides.contains(s)).map(|s| p.root(s)).collect();
    let claimed = versions::claim_stamp(&claim, &look, req.zone, req.now, &p.id);
    let stamp = claimed.stamp.clone();
    let t = req.plan.totals();
    ctl.set(|l| {
        l.phase = Phase::Syncing;
        l.files_total = t.to_right + t.to_left + t.remove_left + t.remove_right + t.moves;
        l.bytes_total = t.to_right_bytes + t.to_left_bytes;
        l.started = Some(std::time::Instant::now());
    });
    let today = req.zone.local(req.now).days;
    let date = {
        let l = req.zone.local(req.now);
        format!("{:04}-{:02}-{:02}", l.year, l.month, l.day)
    };
    let mut x = Exec {
        req,
        ctl,
        out,
        ex: Exclusions::new(&p.exclusions),
        stamp,
        date,
        post: HashMap::new(),
        extra: HashMap::new(),
        fixed: HashSet::new(),
        stop: None,
        rep,
        versioned: [false, false],
        drop_rec: HashSet::new(),
        done_files: 0,
        done_bytes: 0,
    };
    // Leftover temp copies of an interrupted sync: into old versions (never simply deleted). Only
    // on the sides this sync writes and only this pair's own; any other name of that shape is left
    // where it is. The one-way source is such a side only when the person chose a row that
    // changes it (copy left, remove left, keep both): a copy there can leave a temp file too, and
    // as proposed the source stays unwritten.
    let source_chosen = req.plan.rows.iter().any(|r| r.effective.writes(Side::Left) || r.effective == Action::RemoveLeft);
    for (side, rel) in &req.plan.temps {
        let name = rel.rsplit('\\').next().unwrap_or(rel);
        if (sides.contains(side) || source_chosen) && plan::is_own_temp(name, &p.id) {
            let _ = x.aside(*side, rel);
        }
    }
    let n = req.plan.rows.len();
    for i in 0..n {
        if x.stopped() {
            break;
        }
        let mark = (x.done_files, x.done_bytes);
        x.step(i);
        x.counted(i, mark, false);
    }
    if !x.stopped() {
        ctl.set(|l| l.phase = Phase::Removing);
    }
    for i in (0..n).rev() {
        if x.stopped() {
            break;
        }
        let mark = (x.done_files, x.done_bytes);
        x.removal(i);
        x.counted(i, mark, true);
    }
    let lost = matches!(x.stop, Some(Stop::Lost(_)));
    let st = x.new_state();
    let mut rep = x.finish();
    // Left alone in our store because it changed since VibeSync made or listed it, or is a link:
    // said in the report, never acted on.
    let mut left = claimed.left.clone();
    for &side in sides {
        if let Err(e) = versions::unclaim(p.root(side), &claimed)
            && crate::held::refused(&e)
        {
            left.push(format!("{}: {}", versions::store(p.root(side)).display(), describe(&e)));
        }
    }
    left_alone(&mut rep, &left);
    // The state goes in whatever happened: it holds what was done (and only that). Unless the
    // holder of the Control said the sides cannot be trusted (`no_state`; never the window): then
    // nothing is saved or stamped and the zeroed markers make the next compare a first sync.
    let saved = if ctl.no_state.load(Ordering::Relaxed) { Err(std::io::Error::other("a folder of the pair was not the one this sync began with")) } else { state::save(&state_path, &st) };
    match saved {
        Ok(()) => {
            rep.state_saved = true;
            // The sides this sync zeroed now match this state (and only this one), if they are
            // still the very folders it zeroed.
            for (side, _, ours) in &zeroed {
                let side = *side;
                if !long(p.root(side)).is_dir() || !pair::marker_is_ours(p.root(side), &p.id, side, nonce) {
                    continue; // lost or swapped during the sync: the next compare is a first sync
                }
                if let Err(e) = pair::write_marker(p.root(side), &p.id, side, st.generation, 0, req.now, Some(ours)) {
                    rep.failures.push((String::new(), format!("The marker in {} could not be written ({}): the next compare is a first sync", p.root(side).display(), describe(&e))));
                    // Not a row of the table: the result line says it (never a green "Synced").
                    if rep.outcome == Outcome::Ok {
                        rep.outcome = Outcome::Warnings;
                    }
                    rep.message = format!("{} The marker in {} could not be written ({}); the next compare is a first sync.", rep.message, p.root(side).display(), describe(&e));
                }
            }
        }
        Err(e) => {
            rep.failures.push((String::new(), format!("The last-sync state could not be saved: {}", describe(&e))));
            if rep.outcome == Outcome::Ok {
                rep.outcome = Outcome::Warnings;
                rep.message = format!("{} The last-sync state could not be saved ({}); the next compare works it out again.", rep.message, describe(&e));
            }
        }
    }
    let _ = pair::save_last(req.data, &Last::of(p, req.drive, req.now, rep.outcome, rep.message.clone()));
    if !lost {
        ctl.set(|l| l.phase = Phase::Tidying);
        // Old versions pruned on both sides, also one way: a row the person chose (copy left,
        // remove left, keep both) puts them in the source too, in this sync or an earlier one, and
        // they are kept for the pair's days like any other. Only this pair's own are touched, and
        // a source that has none is not judged at all: whatever else is at its `.vibesync` (a
        // link VibeSync never made) is not ours to report on a side the pair does not write.
        let mut left = Vec::new();
        for side in [Side::Left, Side::Right] {
            if !sides.contains(&side) && !versions::holds_own(p.root(side), &p.id) {
                continue;
            }
            left.extend(versions::prune(p.root(side), &p.id, p.keep_days, today, &|| ctl.cancelled()).left);
        }
        if !left.is_empty() {
            left_alone(&mut rep, &left);
            let _ = pair::save_last(req.data, &Last::of(p, req.drive, req.now, rep.outcome, rep.message.clone()));
        }
    }
    rep
}

/// The pair's own data folder `data` held as itself (`cli_guard::own_folder` on its grandparent,
/// the app's data folder, and its last two names, made where missing): Ok(None) where the guard
/// does not hold it (a share, a name it does not take, or the person's own junction at the app's
/// data folder or at its `pairs` folder, by path as before); Err with the sentence, naming
/// the link, when a link is at the pair's own folder or in it.
fn hold_data(data: &Path) -> Result<Option<crate::cli_guard::OwnFolder>, String> {
    use crate::cli_guard::own_folder;
    let link = |at: &Path| format!("A link is at or in this pair's own folder, where its state is written ({}), so nothing was changed.", at.display());
    let is_link = |p: &Path| std::fs::symlink_metadata(p).is_ok_and(|m| m.file_type().is_symlink());
    if is_link(data) {
        return Err(link(data));
    }
    let (Some(id), Some(pairs), Some(base)) = (data.file_name().and_then(|n| n.to_str()), data.parent().and_then(|p| p.file_name()).and_then(|n| n.to_str()), data.parent().and_then(Path::parent)) else { return Ok(None) };
    match own_folder(base, &[pairs, id], true) {
        Ok(f) => match f.list(100_000) {
            Ok(l) => match l.entries.iter().find(|e| e.is_link()) {
                Some(e) => Err(link(&data.join(&e.name))),
                None => Ok(Some(f)),
            },
            Err(_) => Ok(Some(f)),
        },
        // Not held (above the pair's own folder the person's own setup, or a place the guard does
        // not walk): its entries looked at by path, a link among them refused all the same.
        Err(_) => match std::fs::read_dir(data) {
            Ok(rd) => match rd.flatten().map(|e| e.path()).find(|p| is_link(p)) {
                Some(p) => Err(link(&p)),
                None => Ok(None),
            },
            Err(_) => Ok(None),
        },
    }
}

/// What the store work left alone, into the report: each one a line of its own, and
/// the result says it (never a green "Synced").
fn left_alone(rep: &mut Report, left: &[String]) {
    if left.is_empty() {
        return;
    }
    for l in left {
        rep.failures.push((String::new(), l.clone()));
    }
    if rep.outcome == Outcome::Ok {
        rep.outcome = Outcome::Warnings;
    }
    rep.message = format!("{} VibeSync left alone {} item(s) in its own folder that changed since it made them.", rep.message, left.len());
}

struct Exec<'a> {
    req: &'a Request<'a>,
    ctl: &'a Control,
    out: &'a Outcomes,
    ex: Exclusions,
    stamp: String,
    /// Today, for "keep both" names.
    date: String,
    /// The side a step wrote: what is there now (for the new state).
    post: HashMap<u32, Stat>,
    /// "Keep both": the renamed copy's path and its two sides.
    extra: HashMap<u32, (String, Stat, Stat)>,
    /// Rows whose letter case was set right.
    fixed: HashSet<u32>,
    stop: Option<Stop>,
    rep: Report,
    versioned: [bool; 2],
    /// Rows whose target was set aside and could not be put back after a failure: their old
    /// record goes (it would say "on both sides" of a file one side no longer has).
    drop_rec: HashSet<u32>,
    done_files: u64,
    done_bytes: u64,
}

fn idx(s: Side) -> usize {
    match s {
        Side::Left => 0,
        Side::Right => 1,
    }
}

fn same_now(md: &std::fs::Metadata, want: &Ent) -> bool {
    use std::os::windows::fs::MetadataExt;
    if md.file_type().is_symlink() {
        return false;
    }
    match want.kind {
        Kind::Dir => md.is_dir(),
        // Then and now of the very file, read from the same file system: exact.
        // The 2 s slack is for a copy against its original only (the compare's own job);
        // here it let a same-size edit within 2 s of the compare be replaced.
        Kind::File => md.is_file() && md.file_size() == want.size && md.last_write_time() == want.mtime,
        _ => false,
    }
}

/// A step left alone because what it touches is no longer as compared (pub: VibeSync-cli.exe tells
/// such a row, `changed`, from one left alone for another reason without matching other words).
pub const CHANGED: &str = "changed since the compare; compare again";

/// A folder copied whole that left things inside alone says so (its preview did not count them).
fn left_inside(n: u64) -> Option<String> {
    match n {
        0 => None,
        1 => Some("1 thing inside was left alone (online-only, a link, or a name that cannot be copied)".into()),
        n => Some(format!("{} things inside were left alone (online-only, links, or names that cannot be copied)", count(n))),
    }
}

impl Exec<'_> {
    fn plan(&self) -> &Plan {
        self.req.plan
    }

    fn root(&self, side: Side) -> &Path {
        self.req.pair.root(side)
    }

    fn stopped(&mut self) -> bool {
        if self.stop.is_none() && self.ctl.cancelled() {
            self.stop = Some(Stop::Cancelled);
        }
        self.stop.is_some()
    }

    fn mark(&self, i: usize, d: Done, why: Option<String>) {
        self.out.set(i, d, why);
    }

    /// A step failed: note it, and stop the sync if the reason is one every later step shares.
    fn failed(&mut self, i: usize, rel: &str, e: &std::io::Error, what: &str) {
        if is_cancelled(e) {
            self.stop = Some(Stop::Cancelled);
            return;
        }
        for side in [Side::Left, Side::Right] {
            if !long(self.root(side)).is_dir() {
                self.stop = Some(Stop::Lost(side));
                self.mark(i, Done::Failed, Some(format!("the {} folder went away", if side == Side::Left { "left" } else { "right" })));
                return;
            }
        }
        let why = describe(e);
        if is_disk_full(e) {
            self.stop = Some(Stop::Full(why.clone()));
        }
        let reason = if is_locked(e) { format!("{why}; tried again at the next sync") } else if what.is_empty() { why } else { format!("{what}: {why}") };
        self.mark(i, Done::Failed, Some(reason.clone()));
        self.rep.failures.push((rel.to_string(), reason));
    }

    /// Not done because it is no longer as the compare saw it.
    fn changed(&mut self, i: usize, rel: &str) {
        self.mark(i, Done::Left, Some(CHANGED.into()));
        self.rep.failures.push((rel.to_string(), CHANGED.into()));
    }

    /// Is `rel` on `side` still as the compare saw it (`want` None: still not there)?
    fn still(&self, side: Side, rel: &str, want: Option<Ent>) -> std::io::Result<bool> {
        match std::fs::symlink_metadata(at(self.root(side), rel)) {
            // Not there because the whole side went: that is a stop, not "changed".
            Err(_) if !long(self.root(side)).is_dir() => Err(std::io::Error::from_raw_os_error(3)),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(want.is_none()),
            Err(e) => Err(e),
            Ok(md) => Ok(want.is_some_and(|w| same_now(&md, &w))),
        }
    }

    /// The folders above `rel` on `side`, made if missing: none of them a link, from the side
    /// down, each held before the next is made inside it, and all held for the step.
    /// Never the side itself: a side that went away is not made again.
    fn parents(&self, side: Side, rel: &str) -> std::io::Result<Pinned> {
        pin_parents(self.root(side), rel)
    }

    /// `rel` on `side` into this sync's old versions (the pair's own); where it went, in the side.
    fn aside(&mut self, side: Side, rel: &str) -> std::io::Result<String> {
        let r = versions::set_aside_in(self.root(side), &self.stamp, rel, &self.req.pair.id);
        if r.is_ok() {
            self.versioned[idx(side)] = true;
        }
        r
    }

    /// Does this folder hold a `.vibesync` (another pair's side, at any depth)?
    fn holds_store(&self, side: Side, rel: &str) -> bool {
        let mut stack = vec![rel.to_string()];
        while let Some(dir) = stack.pop() {
            let Ok(items) = FsTree::new(self.root(side)).list(&dir) else { return true };
            for it in items {
                if fold(&it.name) == ".VIBESYNC" {
                    return true;
                }
                if it.kind == Kind::Dir {
                    stack.push(plan::join(&dir, &it.name));
                }
            }
        }
        false
    }

    fn progress(&mut self, files: u64, bytes: u64) {
        self.done_files += files;
        self.done_bytes += bytes;
        let (f, b) = (self.done_files, self.done_bytes);
        self.ctl.set(|l| {
            l.files_done = f.min(l.files_total.max(f));
            l.bytes_done = b;
        });
    }

    /// A row that is through (done, failed or left alone) has counted all it adds to the totals,
    /// whichever way it ended, so the progress ends at "N of N". `removal`: the phase (each row
    /// is counted in the one that does it).
    fn counted(&mut self, i: usize, (files, bytes): (u64, u64), removal: bool) {
        let e = self.plan().rows[i].effective;
        if matches!(e, Action::RemoveLeft | Action::RemoveRight) != removal || self.out.get(i) == Done::Pending {
            return; // not this phase's, or not reached (a stop)
        }
        let (f, b) = self.plan().work_of(i);
        let (df, db) = ((files + f).saturating_sub(self.done_files), (bytes + b).saturating_sub(self.done_bytes));
        if df > 0 || db > 0 {
            self.progress(df, db);
        }
    }

    /// Before a step: the live path, the test hook, then the step check (`Control::check_step`):
    /// whether this step may act (always, for the window).
    fn hook(&self, rel: &str) -> bool {
        self.ctl.set(|l| l.current = rel.to_string());
        if let Some(h) = &self.ctl.before_step {
            h(rel);
        }
        self.ctl.check_step.as_ref().is_none_or(|c| c(rel))
    }

    /// Phase one: everything but removals, in tree order.
    fn step(&mut self, i: usize) {
        let row = self.plan().rows[i].clone();
        let eff = row.effective;
        if row.shape == Shape::MovedAway || matches!(eff, Action::RemoveLeft | Action::RemoveRight) {
            return; // its move does it / phase two
        }
        if row.shape == Shape::Special || eff == Action::Skip {
            self.mark(i, Done::Left, None);
            return;
        }
        let mut rel = self.plan().rel(i);
        if !self.hook(&rel) {
            return self.changed(i, &rel);
        }
        // Stopped while its hook ran: this step is not taken (never in the window, whose hook does
        // not cancel; a cancel there lands between steps as before).
        if self.stopped() {
            return;
        }
        if let Some(side) = row.case_fix {
            if !self.case_fix(i, &rel, side) {
                return;
            }
            // The left took the right's name: a copy after it must write that name, or it
            // brings the old spelling back (and the next sync undoes the rename).
            if side == Side::Left
                && let Some(o) = self.plan().other_names.get(&(i as u32))
            {
                rel = plan::join(state::parent_of(&rel), o);
            }
        }
        match (row.shape, eff) {
            (_, Action::Same) => {
                if row.case_fix.is_some() {
                    // A letter-case rename alone is a change (the preview counts it as a move).
                    self.rep.moved += 1;
                }
                self.mark(i, Done::Done, None)
            }
            (Shape::Clash, Action::CopyRight | Action::CopyLeft) => self.replace(i, &rel, if eff == Action::CopyRight { Side::Left } else { Side::Right }),
            (_, Action::CopyRight | Action::CopyLeft) => {
                let from = if eff == Action::CopyRight { Side::Left } else { Side::Right };
                if row.dir {
                    self.make_dir(i, &rel, from);
                } else if row.ent(from).is_some_and(|e| e.kind == Kind::Dir) {
                    // A folder handled whole (Update's folder only on the right).
                    self.copy_whole(i, &rel, from);
                } else {
                    self.copy_file(i, &rel, from, self.plan().rows[i].ent(from.other()));
                }
            }
            (_, Action::MoveRight | Action::MoveLeft) => self.do_move(i, &rel, if eff == Action::MoveRight { Side::Right } else { Side::Left }),
            (_, Action::KeepBoth) => self.keep_both(i, &rel),
            _ => self.mark(i, Done::Left, None),
        }
    }

    /// `Readme` on one side, `README` on the other: the side whose name is out of date follows.
    fn case_fix(&mut self, i: usize, rel: &str, side: Side) -> bool {
        let row = &self.plan().rows[i];
        let other = self.plan().other_names.get(&(i as u32)).map(|s| s.to_string()).unwrap_or_default();
        let (from_name, to_name) = match side {
            Side::Right => (other, row.name.to_string()),
            Side::Left => (row.name.to_string(), other),
        };
        // In the held folder, through its handle.
        match pin(self.root(side), rel, false).and_then(|held| held.rename(&from_name, &held, &to_name)) {
            Ok(_) => {
                self.fixed.insert(i as u32);
                true
            }
            Err(e) => {
                self.failed(i, rel, &e, "Could not change its letter case");
                false
            }
        }
    }

    /// A folder only one side has, made on the other.
    fn make_dir(&mut self, i: usize, rel: &str, from: Side) {
        // The folder it copies must still be there (nothing on the strength of an old preview).
        match self.still(from, rel, self.plan().rows[i].ent(from)) {
            Ok(true) => {}
            Ok(false) => return self.changed(i, rel),
            Err(e) => return self.failed(i, rel, &e, ""),
        }
        let to = from.other();
        // No link above it either, at any level: a refused link folder refuses every
        // folder and file below it. Held until the folder is made, and made through the
        // held folder's handle.
        let held = match pin(self.root(to), rel, false) {
            Ok(h) => h,
            Err(e) => return self.failed(i, rel, &e, "Could not make the folder"),
        };
        // Already there: only a real folder; a link there is refused.
        let made = match held.make_dir(leaf(rel)) {
            Ok((h, true)) => {
                // The other side's attributes, read on its own held folder (best effort).
                if let Ok(src) = pin(self.root(from), rel, true)
                    && let Some(s) = src.target()
                {
                    copy::copy_dir_attributes(s, &h);
                }
                self.rep.folders_made += 1;
                h
            }
            Ok((h, false)) => h,
            Err(e) => return self.failed(i, rel, &e, "Could not make the folder"),
        };
        match copy::stat_of(&made) {
            Ok(s) => {
                self.post.insert(i as u32, s);
                self.mark(i, Done::Done, None);
            }
            Err(e) => self.failed(i, rel, &e, "Could not make the folder"),
        }
    }

    /// Copy one file across: to a temp name first, the old one (if any) to old versions only
    /// once the copy is whole, then into place. `want_to`: what the target must still be (None:
    /// not there), checked before the copy and again right before it is replaced.
    fn copy_file(&mut self, i: usize, rel: &str, from: Side, want_to: Option<Ent>) {
        let row = self.plan().rows[i].clone();
        let to = from.other();
        let want_src = row.ent(from);
        match self.still(from, rel, want_src) {
            Ok(true) => {}
            Ok(false) => return self.changed(i, rel),
            Err(e) => return self.failed(i, rel, &e, ""),
        }
        match self.still(to, rel, want_to) {
            Ok(true) => {}
            Ok(false) => return self.changed(i, rel),
            Err(e) => return self.failed(i, rel, &e, ""),
        }
        match self.put(i, rel, rel, from, want_to) {
            Ok(Some(s)) => {
                self.post.insert(i as u32, s);
                self.mark(i, Done::Done, None);
                let size = want_src.map(|e| e.size).unwrap_or(0);
                self.rep.bytes += size;
                match to {
                    Side::Right => self.rep.copied_right += 1,
                    Side::Left => self.rep.copied_left += 1,
                }
                self.progress(1, size);
            }
            Ok(None) => self.changed(i, rel),
            Err((e, what)) => {
                self.failed(i, rel, &e, what);
                self.progress(1, want_src.map(|e| e.size).unwrap_or(0));
            }
        }
    }

    /// `from_rel` on `from` copied to `to_rel` on the other side, whose entry there must still be
    /// `want_to` (None: not there) when the copy is whole. Ok(None): the source changed while it
    /// was copied (twice), or the target changed meanwhile: left as it was.
    fn put(&mut self, i: usize, from_rel: &str, to_rel: &str, from: Side, want_to: Option<Ent>) -> Result<Option<Stat>, (std::io::Error, &'static str)> {
        let to = from.other();
        let src = at(self.root(from), from_rel);
        let fin = at(self.root(to), to_rel);
        let name = leaf(to_rel);
        let tmp_name = plan::temp_name(std::ffi::OsStr::new(name), &self.req.pair.id).to_string_lossy().into_owned();
        // Read from the side itself, not through a link on the way (nor a link in its place);
        // written to the other side the same way. Both held for the whole copy and the
        // rename into place; the temp file made, filled, moved and deleted only through
        // the held folder.
        let _src = pin(self.root(from), from_rel, true).map_err(|e| (e, ""))?;
        let dst = self.parents(to, to_rel).map_err(|e| (e, "Could not make its folder"))?;
        let _ = dst.remove(&tmp_name, false);
        let tmp = dst.temp(&tmp_name, fin.with_file_name(&tmp_name)).map_err(|e| (e, ""))?;
        let ctl = self.ctl;
        let base = self.done_bytes;
        let mut attempt = 0;
        let stamp = loop {
            let before = match copy::stat(&src) {
                Ok(b) => b,
                Err(e) => {
                    tmp.discard(&dst);
                    return Err((e, ""));
                }
            };
            let hooked = std::sync::atomic::AtomicBool::new(false);
            let progress = |n: u64| {
                ctl.set(|l| l.bytes_done = base + n);
                if let Some(h) = &ctl.during_copy
                    && !hooked.swap(true, Ordering::Relaxed)
                {
                    h(from_rel);
                }
            };
            if let Err(e) = tmp.fill(&dst, &src, &ctl.cancel, &progress, attempt > 0) {
                tmp.discard(&dst);
                // "Disk full" for a file past FAT32's limit on a drive with room for it is the
                // file's own failure, not a reason to stop the sync.
                let free = if is_disk_full(&e) { copy::free_space(&long(self.root(to))) } else { None };
                return Err((copy::full_or_too_big(e, before.0, free), ""));
            }
            let after = copy::stat(&src).unwrap_or((u64::MAX, 0));
            if after == before {
                break after.1;
            }
            // Written to while it was copied: the copy may be torn. Once more, then leave it.
            attempt += 1;
            if attempt == 2 {
                tmp.discard(&dst);
                return Ok(None);
            }
        };
        if let Err(e) = tmp.stamp(stamp) {
            tmp.discard(&dst);
            return Err((e, "Could not set its time"));
        }
        // The target once more, now that the copy is whole (a long copy gives the other side
        // time to change): what is about to be replaced must be what the compare saw.
        match self.still(to, to_rel, want_to) {
            Ok(true) => {}
            Ok(false) => {
                tmp.discard(&dst);
                return Ok(None);
            }
            Err(e) => {
                tmp.discard(&dst);
                return Err((e, ""));
            }
        }
        let mut aside = None;
        if std::fs::symlink_metadata(&fin).is_ok() {
            // The old one goes to old versions now, not before: had the copy failed, it would
            // still be in place.
            match self.aside(to, to_rel) {
                Ok(p) => aside = Some(p),
                Err(e) => {
                    tmp.discard(&dst);
                    return Err((e, "Could not move the old one to old versions"));
                }
            }
        }
        let mut tmp = tmp;
        let placed = match tmp.place(&dst, name) {
            Ok(f) => f,
            Err(e) => {
                // The old one back in its place, through held folders too: a failed
                // step leaves the side as it was.
                if let Some(a) = aside
                    && held::move_within(self.root(to), &a, to_rel).is_err()
                {
                    self.drop_rec.insert(i as u32);
                }
                tmp.discard(&dst);
                return Err((e, "Could not put the copy in place"));
            }
        };
        // In place: done, even if its id cannot be read now (then the record has none, and the
        // next compare just looks again).
        Ok(Some(copy::stat_of(&placed).unwrap_or_else(|_| {
            let (size, mtime) = copy::stat(&fin).unwrap_or((u64::MAX, 0));
            Stat { size, mtime, ..Stat::default() }
        })))
    }

    /// A folder copied whole to the other side, which does not have it (Update's folder only on
    /// the right, chosen to copy; or the winner of a file/folder clash).
    fn copy_whole(&mut self, i: usize, rel: &str, from: Side) {
        let to = from.other();
        match self.still(to, rel, None) {
            Ok(true) => {}
            Ok(false) => return self.changed(i, rel),
            Err(e) => return self.failed(i, rel, &e, ""),
        }
        if let Some(n) = self.tree(i, rel, from) {
            self.mark(i, Done::Done, left_inside(n));
        }
    }

    /// Make `rel` (a folder of `from`) on the other side with everything in it. Some: done, with
    /// how many things inside were left alone (links, online-only files, names that cannot be
    /// copied: never followed or read, as everywhere else). None: it stopped or failed (said
    /// already).
    fn tree(&mut self, i: usize, rel: &str, from: Side) -> Option<u64> {
        let to = from.other();
        let mut stack = vec![rel.to_string()];
        let (mut tried, mut failed, mut first, mut skipped) = (0u64, 0u64, String::new(), 0u64);
        while let Some(dir) = stack.pop() {
            if self.stopped() {
                return None;
            }
            // No link on the way on either side, at any level, held while this folder
            // is made and filled, and made through the held folder's handle.
            let (to_held, from_held) = match pin(self.root(to), &dir, false).and_then(|a| pin(self.root(from), &dir, true).map(|b| (a, b))) {
                Ok(h) => h,
                Err(e) => {
                    self.failed(i, &dir, &e, "Could not make the folder");
                    return None;
                }
            };
            // Already there: only a real folder, asked without following links (a junction
            // planted since the compare would carry the copy elsewhere).
            match to_held.make_dir(leaf(&dir)) {
                Ok((h, made)) => {
                    if made && dir == rel {
                        self.rep.folders_made += 1;
                    }
                    if let Some(s) = from_held.target() {
                        copy::copy_dir_attributes(s, &h);
                    }
                }
                Err(e) => {
                    self.failed(i, &dir, &e, "Could not make the folder");
                    return None;
                }
            }
            let items = match FsTree::new(self.root(from)).list(&dir) {
                Ok(v) => v,
                Err(e) => {
                    self.failed(i, &dir, &e, "Could not read the folder");
                    return None;
                }
            };
            for it in items {
                let path = plan::join(&dir, &it.name);
                let f = fold(&it.name);
                if f == ".VIBESYNC" || f == "$RECYCLE.BIN" || f == "SYSTEM VOLUME INFORMATION" || self.ex.excludes(&path, &it.name) {
                    continue;
                }
                match it.kind {
                    Kind::Dir => stack.push(path),
                    Kind::File if !plan::is_temp(&it.name) => {
                        if self.stopped() {
                            return None;
                        }
                        let go = self.hook(&path);
                        if self.stopped() {
                            return None;
                        }
                        tried += 1;
                        if !go {
                            // The step check said no for this file: left as it is, said as changed.
                            failed += 1;
                            if first.is_empty() {
                                first = CHANGED.into();
                            }
                            self.rep.failures.push((path.clone(), CHANGED.into()));
                            continue;
                        }
                        match self.put(i, &path, &path, from, None) {
                            Ok(Some(_)) => {
                                self.rep.bytes += it.size;
                                match to {
                                    Side::Right => self.rep.copied_right += 1,
                                    Side::Left => self.rep.copied_left += 1,
                                }
                            }
                            Ok(None) => {
                                failed += 1;
                                if first.is_empty() {
                                    first = CHANGED.into();
                                }
                                self.rep.failures.push((path.clone(), CHANGED.into()));
                            }
                            Err((e, what)) => {
                                if is_cancelled(&e) {
                                    self.stop = Some(Stop::Cancelled);
                                    return None;
                                }
                                failed += 1;
                                let why = if what.is_empty() { describe(&e) } else { format!("{what}: {}", describe(&e)) };
                                if first.is_empty() {
                                    first = why.clone();
                                }
                                // A full disk: `failed` lists the file itself.
                                if !is_disk_full(&e) {
                                    self.rep.failures.push((path.clone(), why));
                                }
                                if !long(self.root(Side::Left)).is_dir() || !long(self.root(Side::Right)).is_dir() || is_disk_full(&e) {
                                    self.failed(i, &path, &e, what);
                                    return None;
                                }
                            }
                        }
                        self.progress(1, it.size);
                    }
                    Kind::Placeholder | Kind::Link | Kind::BadName => skipped += 1,
                    _ => {}
                }
            }
        }
        if failed > 0 {
            // Each file's own reason is in the failures; the row says how many, and the first.
            self.mark(i, Done::Failed, Some(format!("{} of {} inside could not be copied: {first}", count(failed), files(tried))));
            return None;
        }
        if let Ok(s) = copy::stat_id(&at(self.root(to), rel)) {
            self.post.insert(i as u32, s);
        }
        Some(skipped)
    }

    /// A file on one side, a folder on the other: the loser goes to old versions (whole), then
    /// the winner is copied over.
    fn replace(&mut self, i: usize, rel: &str, from: Side) {
        let row = self.plan().rows[i].clone();
        let to = from.other();
        for side in [Side::Left, Side::Right] {
            match self.still(side, rel, row.ent(side)) {
                Ok(true) => {}
                Ok(false) => return self.changed(i, rel),
                Err(e) => return self.failed(i, rel, &e, ""),
            }
        }
        if row.ent(to).is_some_and(|e| e.kind == Kind::Dir) && self.holds_store(to, rel) {
            // Keeping the folder prevents a planned copy, even if every other row succeeded.
            let why = "Could not replace this folder because it holds another pair's VibeSync folder.";
            self.rep.failures.push((rel.to_string(), why.into()));
            return self.mark(i, Done::Failed, Some(why.into()));
        }
        let aside = match self.aside(to, rel) {
            Ok(p) => p,
            Err(e) => return self.failed(i, rel, &e, "Could not move it to old versions"),
        };
        let counted = (self.rep.copied_left, self.rep.copied_right, self.rep.bytes, self.rep.folders_made);
        let ok = if row.ent(from).is_some_and(|e| e.kind == Kind::Dir) {
            match self.tree(i, rel, from) {
                Some(n) => {
                    self.mark(i, Done::Done, left_inside(n));
                    true
                }
                None => false,
            }
        } else {
            self.copy_file(i, rel, from, None);
            self.out.get(i) == Done::Done
        };
        if ok {
            let gone = self.plan().leaving(i, to);
            match to {
                Side::Left => self.rep.removed_left += gone,
                Side::Right => self.rep.removed_right += gone,
            }
            if row.ent(to).is_some_and(|e| e.kind == Kind::Dir) {
                self.rep.folders_removed += 1;
            }
            return;
        }
        // The winner did not get across: whatever part of it did goes to old versions too, and
        // the loser comes back, so that side is as it was (and the result does not count what
        // went back).
        (self.rep.copied_left, self.rep.copied_right, self.rep.bytes, self.rep.folders_made) = counted;
        let fin = at(self.root(to), rel);
        let cleared = std::fs::symlink_metadata(&fin).is_err() || self.aside(to, rel).is_ok();
        // Back through the held folders at both ends, as every forward step.
        if !(cleared && held::move_within(self.root(to), &aside, rel).is_ok()) {
            self.drop_rec.insert(i as u32);
        }
    }

    /// The other side moved it: this side renames its copy (the moved file's old place is the
    /// partner row).
    fn do_move(&mut self, i: usize, rel: &str, on: Side) {
        let src = self.plan().partner[&(i as u32)] as usize;
        let src_rel = self.plan().rel(src);
        let src_ent = self.plan().rows[src].ent(on);
        for (r, want) in [(&src_rel, src_ent), (&rel.to_string(), None)] {
            match self.still(on, r, want) {
                Ok(true) => {}
                Ok(false) => {
                    self.mark(src, Done::Left, None);
                    return self.changed(i, rel);
                }
                Err(e) => return self.failed(i, rel, &e, ""),
            }
        }
        // The file moved is taken from the side itself, not through a link on the way;
        // both ways held for the rename, made through their handles.
        let from = match pin(self.root(on), &src_rel, false) {
            Ok(h) => h,
            Err(e) => return self.failed(i, rel, &e, "Could not move it"),
        };
        let to = match self.parents(on, rel) {
            Ok(h) => h,
            Err(e) => return self.failed(i, rel, &e, "Could not make its folder"),
        };
        match from.rename(leaf(&src_rel), &to, leaf(rel)) {
            Ok(f) => {
                if let Ok(s) = copy::stat_of(&f) {
                    self.post.insert(i as u32, s);
                }
                self.mark(i, Done::Done, None);
                self.mark(src, Done::Done, None);
                self.rep.moved += 1;
                self.progress(1, 0);
            }
            Err(e) => self.failed(i, rel, &e, "Could not move it"),
        }
    }

    /// Both stay: the older one is renamed `name (conflict YYYY-MM-DD).ext` where it is and
    /// copied across; the newer one is copied into its place.
    fn keep_both(&mut self, i: usize, rel: &str) {
        let row = self.plan().rows[i].clone();
        let (Some(l), Some(r)) = (row.l, row.r) else { return self.mark(i, Done::Left, None) };
        for (side, e) in [(Side::Left, l), (Side::Right, r)] {
            match self.still(side, rel, Some(e)) {
                Ok(true) => {}
                Ok(false) => return self.changed(i, rel),
                Err(e) => return self.failed(i, rel, &e, ""),
            }
        }
        let newer = if l.mtime >= r.mtime { Side::Left } else { Side::Right };
        let older = newer.other();
        let cname = self.conflict_name(rel);
        // Held for the whole step, its undo included; renamed through the held folder.
        // The conflict name is in the same folder.
        let old = match pin(self.root(older), rel, false).and_then(|old| old.rename(leaf(rel), &old, leaf(&cname)).map(|_| old)) {
            Ok(h) => h,
            Err(e) => return self.failed(i, rel, &e, "Could not rename the older one"),
        };
        // A failure from here on undoes the steps before it: both sides as they were, the newer
        // side's copy deleted through its own held folders.
        let undo = |x: &mut Self, copied: bool| {
            let mut back = true;
            if copied {
                back &= held::remove_within(x.root(newer), &cname).is_ok();
            }
            back &= old.rename(leaf(&cname), &old, leaf(rel)).is_ok();
            if !back {
                x.drop_rec.insert(i as u32);
            }
        };
        let a = match self.put(i, &cname, &cname, older, None) {
            Ok(Some(s)) => s,
            Ok(None) => {
                undo(self, false);
                return self.changed(i, rel);
            }
            Err((e, what)) => {
                undo(self, false);
                return self.failed(i, &cname, &e, what);
            }
        };
        let b = match self.put(i, rel, rel, newer, None) {
            Ok(Some(s)) => s,
            Ok(None) => {
                undo(self, true);
                return self.changed(i, rel);
            }
            Err((e, what)) => {
                undo(self, true);
                return self.failed(i, rel, &e, what);
            }
        };
        let old_side = copy::stat_id(&at(self.root(older), &cname)).unwrap_or_default();
        let (cl, cr) = if older == Side::Left { (old_side, a) } else { (a, old_side) };
        self.extra.insert(i as u32, (cname, cl, cr));
        self.post.insert(i as u32, b);
        self.rep.copied_left += 1;
        self.rep.copied_right += 1;
        self.progress(2, l.size + r.size);
        self.mark(i, Done::Done, None);
    }

    fn conflict_name(&self, rel: &str) -> String {
        let parent = state::parent_of(rel);
        let name = rel.rsplit('\\').next().unwrap_or(rel);
        let (stem, ext) = match name.rfind('.') {
            Some(k) if k > 0 => (&name[..k], &name[k..]),
            _ => (name, ""),
        };
        let mut n = 1;
        loop {
            let tag = if n == 1 { format!("conflict {}", self.date) } else { format!("conflict {} {n}", self.date) };
            let c = plan::join(parent, &format!("{stem} ({tag}){ext}"));
            let free = [Side::Left, Side::Right].iter().all(|&s| std::fs::symlink_metadata(at(self.root(s), &c)).is_err());
            if free || n > 999 {
                return c;
            }
            n += 1;
        }
    }

    /// Phase two: removals (deepest first), each into its side's old versions.
    fn removal(&mut self, i: usize) {
        let row = self.plan().rows[i].clone();
        let side = match row.effective {
            Action::RemoveLeft => Side::Left,
            Action::RemoveRight => Side::Right,
            _ => return,
        };
        if row.shape == Shape::MovedAway {
            return;
        }
        let rel = self.plan().rel(i);
        if !self.hook(&rel) {
            return self.changed(i, &rel);
        }
        if self.stopped() {
            return;
        }
        if row.dir {
            // Everything inside went first (or is listed as staying): only an empty folder, or one
            // holding nothing but what is never synced, goes.
            // Not through a link on the way: it would remove a folder elsewhere. Removed
            // through the held folder's handle; a link in its place is refused.
            match pin(self.root(side), &rel, false).and_then(|held| held.remove(leaf(&rel), true)) {
                Ok(()) => {
                    self.rep.folders_removed += 1;
                    self.mark(i, Done::Done, None)
                }
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => self.mark(i, Done::Done, None),
                Err(e) if e.raw_os_error() == Some(145) => {
                    if self.only_unsynced(side, &rel) {
                        match self.aside(side, &rel) {
                            Ok(_) => {
                                self.rep.folders_removed += 1;
                                self.mark(i, Done::Done, None);
                            }
                            Err(e) => self.failed(i, &rel, &e, "Could not move it to old versions"),
                        }
                    } else {
                        self.mark(i, Done::Left, Some("not empty: something new is in it; kept".into()));
                    }
                }
                Err(e) => self.failed(i, &rel, &e, "Could not remove the folder"),
            }
            return;
        }
        match self.still(side, &rel, row.ent(side)) {
            Ok(true) => {}
            Ok(false) => return self.changed(i, &rel),
            Err(e) => return self.failed(i, &rel, &e, ""),
        }
        if row.ent(side).is_some_and(|e| e.kind == Kind::Dir) && self.holds_store(side, &rel) {
            return self.mark(i, Done::Left, Some("it holds another pair's VibeSync folder; kept".into()));
        }
        match self.aside(side, &rel) {
            Ok(_) => {
                let n = self.plan().leaving(i, side);
                match side {
                    Side::Left => self.rep.removed_left += n,
                    Side::Right => self.rep.removed_right += n,
                }
                if row.ent(side).is_some_and(|e| e.kind == Kind::Dir) {
                    self.rep.folders_removed += 1;
                }
                self.mark(i, Done::Done, None);
                self.progress(n, 0);
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound && long(self.root(side)).is_dir() => self.changed(i, &rel),
            Err(e) => self.failed(i, &rel, &e, "Could not move it to old versions"),
        }
    }

    /// Is everything left in this folder something a sync never touches (excluded names, our
    /// own folder, temp leftovers)?
    fn only_unsynced(&self, side: Side, rel: &str) -> bool {
        let mut stack = vec![rel.to_string()];
        while let Some(dir) = stack.pop() {
            let Ok(items) = FsTree::new(self.root(side)).list(&dir) else { return false };
            for it in items {
                let path = plan::join(&dir, &it.name);
                let f = fold(&it.name);
                // Another pair's own folder (its marker, its old versions): the folder stays.
                if f == ".VIBESYNC" {
                    return false;
                }
                if self.ex.excludes(&path, &it.name) || (it.kind == Kind::File && plan::is_temp(&it.name)) {
                    continue;
                }
                if it.kind == Kind::Dir {
                    stack.push(path);
                } else {
                    return false;
                }
            }
        }
        true
    }

    /// The state after this sync: a record for every row that is the same on both sides now
    /// (done, or the same already); every other row keeps its old record (two-way), so what
    /// was not done is found again by the next compare.
    fn new_state(&self) -> State {
        let p = self.plan();
        let pair = self.req.pair;
        let mut s = State::new(&pair.id, &pair.left, &pair.right, self.req.drive);
        let two = p.mode == Mode::TwoWay;
        let meta = |e: Option<Ent>| e.map(|e| e.meta()).unwrap_or_default();
        let st_meta = |s: &Stat| Meta { size: s.size, mtime: s.mtime, id: s.id };
        for (i, row) in p.rows.iter().enumerate() {
            let done = self.out.get(i) == Done::Done;
            let post = self.post.get(&(i as u32));
            // The same on both sides when compared: recorded so, reached or not (the plan keeps
            // no old record for it).
            let same = row.effective == Action::Same && row.shape != Shape::Special && row.l.is_some() && row.r.is_some();
            let rec: Option<(Meta, Meta, bool)> = if same {
                Some((meta(row.l), meta(row.r), row.dir || row.l.is_some_and(|e| e.kind == Kind::Dir)))
            } else if !done {
                None
            } else {
                match row.effective {
                    Action::CopyRight => post.map(|x| (meta(row.l), st_meta(x), x.dir)),
                    Action::CopyLeft => post.map(|x| (st_meta(x), meta(row.r), x.dir)),
                    Action::MoveRight => post.map(|x| (meta(row.l), st_meta(x), false)),
                    Action::MoveLeft => post.map(|x| (st_meta(x), meta(row.r), false)),
                    Action::KeepBoth => post.map(|x| {
                        let newer_left = row.l.unwrap().mtime >= row.r.unwrap().mtime;
                        if newer_left { (meta(row.l), st_meta(x), false) } else { (st_meta(x), meta(row.r), false) }
                    }),
                    _ => None,
                }
            };
            match rec {
                Some((l, r, dir)) => {
                    let fixed = done && self.fixed.contains(&(i as u32));
                    let other = p.other_names.get(&(i as u32)).map(|o| o.to_string());
                    let (name_l, name_r) = match (row.case_fix, fixed) {
                        (Some(Side::Left), true) => (other.clone().unwrap_or_else(|| row.name.to_string()), None),
                        (Some(Side::Right), true) => (row.name.to_string(), None),
                        // A copy to the right puts the left's name there.
                        _ if row.effective == Action::CopyRight => (row.name.to_string(), None),
                        _ => (row.name.to_string(), other),
                    };
                    let parent = if row.parent == NONE { String::new() } else { p.rel(row.parent as usize) };
                    s.push(Rec { rel: plan::join(&parent, &name_l).into_boxed_str(), name_r: name_r.map(String::into_boxed_str), dir, l, r });
                    if let Some((cname, cl, cr)) = self.extra.get(&(i as u32)) {
                        s.push(Rec { rel: cname.as_str().into(), name_r: None, dir: false, l: st_meta(cl), r: st_meta(cr) });
                    }
                }
                None if done => {} // removed, or moved away: no record
                None if two => {
                    if row.rec != NONE && !self.drop_rec.contains(&(i as u32)) {
                        s.push(p.old.recs[row.rec as usize].clone());
                    }
                    if row.keep_below && row.rec != NONE {
                        let rel = p.rel(i);
                        for k in p.old.under(&rel) {
                            s.push(p.old.recs[k as usize].clone());
                        }
                    }
                }
                None => {}
            }
        }
        s
    }

    fn finish(mut self) -> Report {
        let p = self.req.pair;
        let mut rep = std::mem::take(&mut self.rep);
        for side in [Side::Left, Side::Right] {
            if self.versioned[idx(side)] {
                rep.versions.push(versions::run_dir(p.root(side), &self.stamp));
            }
        }
        let mut parts = Vec::new();
        if rep.copied_right > 0 {
            parts.push(format!("{} copied right", count(rep.copied_right)));
        }
        if rep.copied_left > 0 {
            parts.push(format!("{} copied left", count(rep.copied_left)));
        }
        let removed = rep.removed_left + rep.removed_right;
        if removed > 0 {
            parts.push(format!("{} removed (kept as old versions)", count(removed)));
        }
        if rep.moved > 0 {
            parts.push(format!("{} moved", count(rep.moved)));
        }
        let folders = |n: u64| if n == 1 { "1 folder".to_string() } else { format!("{} folders", count(n)) };
        if rep.folders_made > 0 {
            parts.push(format!("{} made", folders(rep.folders_made)));
        }
        if rep.folders_removed > 0 {
            parts.push(format!("{} removed", folders(rep.folders_removed)));
        }
        let failed = rep.failures.len() as u64;
        let did = match (parts.is_empty(), failed) {
            (true, 0) => "nothing needed changing".to_string(),
            (true, _) => "nothing was changed".to_string(),
            _ => parts.join(", "),
        };
        let tail = if failed > 0 { format!(" {} could not be synced.", if failed == 1 { "1 file".into() } else { files(failed) }) } else { String::new() };
        rep.halted = match &self.stop {
            Some(Stop::Lost(side)) => Some(Halted::Lost(*side)),
            Some(Stop::Full(_)) => Some(Halted::Full),
            Some(Stop::Cancelled) | None => None,
        };
        (rep.outcome, rep.message) = match &self.stop {
            Some(Stop::Cancelled) => (Outcome::Cancelled, format!("Cancelled: {did}.{tail}")),
            Some(Stop::Lost(side)) => {
                let root = p.root(*side);
                (Outcome::Failed, format!("Lost {} during the sync: {did} before that.{tail}", root.display()))
            }
            Some(Stop::Full(why)) => (Outcome::Failed, format!("{why}: {did} before that. Free some space, or keep old versions for a shorter time.{tail}")),
            None if failed > 0 => (Outcome::Warnings, format!("Synced: {did}.{tail}")),
            None => (Outcome::Ok, format!("Synced: {did}.")),
        };
        rep
    }
}
