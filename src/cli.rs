//! The command line, for scripts and AI agents: `VibeSync-cli.exe <command> [arguments]` (contract
//! 2, the same in every VibeWare app), a console program beside the window's exe
//! (src/bin/vibesync-cli.rs hands over here). Exactly one JSON document on stdout and an exit code;
//! no window, dialog, tray, elevation, release-list check or settings write.
//!
//! It never syncs (this round reads only): nothing in either folder of a pair is copied, replaced,
//! moved or removed, and nothing of the window's is written (pairs.json, a pair's last-sync state,
//! last result and lock, the markers and old versions inside the sides). What it reads:
//! - `pairs`: the window's pairs.json and each pair's last.json, read only, capped and parsed here
//!   (the window's own loaders set a damaged file aside and give an empty id a new one at every
//!   load: neither runs here). A side is never opened for it.
//! - `plan`: the preview a Compare in the window would show now, made by the engine's own planner
//!   (`plan::plan`, its choices `Plan::set` and its safety stop `Plan::check`) over listings that
//!   never follow a link: every folder is listed through the engine's read-only folders
//!   (`held::look_in`, which refuses a link at any level and shares everything, so nothing in the
//!   side is kept from being renamed meanwhile), file contents for `--compare content` are read
//!   through `held::look_at` the same way, and the last-sync state is parsed from the guard's own
//!   capped handle (`state::parse`: a damaged one is left where it is). Both folders come from what the
//!   person saved: each saved path goes through the family's path rule (the saved servers are the
//!   known ones, F13's exception for saved pairs) and then a walk from its drive down that looks at
//!   each step as itself, BEFORE anything opens it; the engine is handed exactly the path that was
//!   checked (`Checked::as_path()`). A saved path with a link on the way is never opened through
//!   (`side_link`: the window would follow it).
//! - `versions`: the old versions this pair's syncs set aside in each side's `.vibesync\versions`
//!   (each stamp folder's `.owner` tag names its pair), through the same held folders.
//!
//! The family's shared plumbing does the rest (`cli_core`: the command table below is what the
//! parser takes and what `help` says, the envelope, `--out` checked before any work, the panic
//! document; `cli_guard`: the path rule, the capped and checked readers, the writers). An error's
//! `message` is always one of the fixed sentences here or in the shared files: what the caller
//! typed and what came from outside goes beside it, in `path`, `value`, `detail`, `state`, `items`
//! and `lossy`. File and folder names from the two sides (a stick or a share can hold names anyone
//! made) are string values only, never in a `summary`.

// Core's `Failure` is the error of every step here (some 180 bytes), handed straight up to core.
#![allow(clippy::result_large_err)]

use crate::cli_core::{self as core, Arg, Call, Cmd, Def, Failure, J, Opt, Outcome, Type, Usage};
use crate::cli_guard::{self as guard, Checked, Places, Probe, Protected, ReadRefusal};
use crate::exclude::{Exclusions, fold};
use crate::pair::{self, Pair};
use crate::plan::{self, Action, Bytes, Compare, Item, Kind, Mode, Options, Plan, Shape, Side, Tree, Why};
use crate::state::{self, State};
use std::ffi::{OsStr, OsString};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

/// A panic's one sentence (`internal`): nothing of the panic's own text, which may hold anything.
pub const INTERNAL: &str = "Something went wrong inside VibeSync; this is a bug.";
/// The most of pairs.json read (a pair is well under 1 KB).
const PAIRS_CAP: u64 = 4 << 20;
/// The most of a pair's last.json read (the window's is a few hundred bytes).
const LAST_CAP: u64 = 64 << 10;
/// The most of a pair's last-sync state read (100 000 records are about 10 MB).
pub const STATE_CAP: u64 = 256 << 20;
/// Entries listed in one call, both sides together, at most: past it the answer is `partial`.
pub const ENTRIES_CAP: u64 = 2_000_000;
/// Folder levels below a side listed at most: deeper is `partial` (`too_deep`).
pub const DEPTH_CAP: usize = 256;
/// `--max`'s default (F25: every job has an end).
const MAX_DEFAULT: Duration = Duration::from_secs(110);
/// `--find` and a pair's name or id as given, at most (characters).
const TEXT_CAP: usize = 256;
/// A `--set` path at most (UTF-16 units: the longest path Windows takes).
const SET_PATH_CAP: usize = 32_767;
/// A pair's name in a summary, at most (characters, cleaned).
const NAME_SHOWN: usize = 64;
/// FILE_ATTRIBUTE_OFFLINE, RECALL_ON_OPEN, RECALL_ON_DATA_ACCESS: a cloud file whose data is not on
/// this PC (reading it downloads it).
const ONLINE_ONLY: u32 = 0x1000 | 0x4_0000 | 0x40_0000;
/// Windows' errors for a drive or share that is not there (not ready, bad net path or name, the
/// network gone): the side is not connected.
const NOT_CONNECTED: &[i32] = &[15, 21, 53, 64, 67, 1231, 1232];

/// An object in the order written.
macro_rules! obj {
    ($($k:literal => $v:expr),* $(,)?) => { J::Obj(vec![$(($k.to_string(), J::from($v))),*]) };
}

// ---------- the command table (what the parser takes and help says) ----------

const MODE_WORDS: &[&str] = &["two-way", "mirror", "update"];
const COMPARE_WORDS: &[&str] = &["time", "content"];
const CONFLICT_WORDS: &[&str] = &["skip", "keep-left", "keep-right", "keep-both"];
const ACTION_VALUES: &[&str] = &["same", "copy_right", "copy_left", "remove_left", "remove_right", "move_right", "move_left", "keep_both", "skip"];
const WHY_VALUES: &[&str] = &[
    "same", "new_left", "new_right", "changed_left", "changed_right", "deleted_left", "deleted_right", "both_changed", "both_new", "deleted_left_changed_right", "changed_left_deleted_right", "only_left", "only_right", "differs",
    "left_newer", "right_not_older", "type_clash", "type_changed_left", "type_changed_right", "moved_left", "moved_right", "left_alone",
];
const KIND_VALUES: &[&str] = &["file", "folder", "link", "online_only", "bad_name"];
const LEFT_ALONE_VALUES: &[&str] = &["link", "online_only", "bad_name", "case_twins", "unreadable", "not_compared", "changed_while_reading"];
const MARKER_VALUES: &[&str] = &["ours", "older", "no_state", "not_used", "other_side", "other_pair", "damaged", "link", "missing", "unknown"];
const NOT_READY_VALUES: &[&str] = &["nothing_to_do", "safety_stop", "mode_not_saved"];
const NOTE_VALUES: &[&str] = &["state_damaged", "folders_changed", "not_as_last_synced"];
const CONFLICT_RULE_VALUES: &[&str] = &["taken", "not_taken"];
const OUTCOME_VALUES: &[&str] = &["ok", "warnings", "failed", "cancelled"];
const SETTINGS_VALUES: &[&str] = &["read", "missing", "damaged", "unreadable"];
const UNUSABLE_VALUES: &[&str] = &["no_id", "bad_id"];
const PATH_STATE_VALUES: &[&str] = &["ok", "not_a_path", "relative", "device", "verbatim_share", "server_form", "unknown_server", "stream"];
const LAST_STATE_VALUES: &[&str] = &["read", "none", "damaged", "unreadable"];
const STORE_VALUES: &[&str] = &[
    "ok", "none", "not_a_folder", "store_link", "unreadable", "side_missing", "not_connected", "side_link", "unknown_folder", "link_elsewhere", "not_a_path", "relative", "device", "verbatim_share", "server_form", "unknown_server", "stream",
];
const SIDE_VALUES: &[&str] = &["left", "right"];

const PAIR_ARG: Arg = Arg {
    name: "pair",
    ty: Type::Text("pair name or id"),
    required: true,
    many: false,
    meaning: "A pair saved in the window, by its name (any letter case) or its id, as pairs lists them. Two pairs of one name: use the id.",
};

const MAX_OPT: Opt = Opt::value(
    "--max",
    Type::Duration { min_ms: 1000, max_ms: 600_000 },
    Def::Text("110s"),
    "The longest the command may take, 1s to 10m: when it is not done by then it stops and answers partial (state time_limit), nothing planned.",
);

const PAIRS: Cmd = Cmd {
    name: "pairs",
    purpose: "The pairs saved in the VibeSync window: each one's two folders exactly as saved, how it syncs, what it leaves out, its last sync's result and whether it is syncing right now. Neither folder of any pair is opened.",
    options: &[core::limit(1, 1000, 100, "How many pairs are listed.")],
    examples: &["pairs", "pairs --limit 10 --out pairs.json"],
    result: "summary (counts only, never a name or a path), settings (pairs.json read, missing, damaged or unreadable: missing, damaged and unreadable all list no pair), pairs [ { id, name, usable (false: the window gives it an id of its own when it next saves it; plan and versions do not take it), unusable (unusable_values, null when usable), left { path (exactly as saved), share (a \\\\server\\share path), path_state (path_state_values: ok, or the path rule's word for a saved path that is never opened) }, right { the same }, mode (mode_values), compare (compare_values), exclusions [ the names and patterns left out, as saved ], keep_days (how long old versions are kept, 0: always), compare_on_open, busy (a sync of this pair is under way in a VibeSync window right now), last { when, outcome (outcome_values), line (the window's own result line) } (null when there is none), last_state (last_state_values) } ], pairs_total, more.",
    values: &[("settings", SETTINGS_VALUES), ("unusable", UNUSABLE_VALUES), ("path_state", PATH_STATE_VALUES), ("mode", MODE_WORDS), ("compare", COMPARE_WORDS), ("outcome", OUTCOME_VALUES), ("last_state", LAST_STATE_VALUES)],
    ..Cmd::EMPTY
};

const PLAN: Cmd = Cmd {
    name: "plan",
    purpose: "The preview: what a Sync of a saved pair in the window would do now, file by file, on each side (copy, replace, move, remove into old versions, keep both), with its conflicts and the safety stop's verdict. It changes nothing: the window's Compare, made by the same planner, without ever following a link. Syncing stays in the window for now.",
    args: &[PAIR_ARG],
    options: &[
        Opt::value("--mode", Type::Words(MODE_WORDS), Def::None, "Preview as if the pair synced this way (nothing is saved: the pair keeps its own). A plan in a mode the pair does not have is never ready (not_ready mode_not_saved): which way a pair syncs is the person's choice, in the window."),
        Opt::value("--compare", Type::Words(COMPARE_WORDS), Def::None, "Compare by size and modified time (time) or by the bytes themselves (content: both files read whole, which takes as long as reading them). Nothing is saved: the pair keeps its own."),
        Opt::value("--conflicts", Type::Words(CONFLICT_WORDS), Def::None, "What every conflict gets, where the row can take it: skip (as proposed), keep-left (the left's goes right), keep-right (the right's goes left), keep-both (the older one renamed name (conflict YYYY-MM-DD).ext, both kept). A conflict that cannot take it (a deletion against a change) stays skipped, said per row (conflict_rule not_taken). --set wins over it."),
        Opt { name: "--set", kind: core::Kind::Repeat(1000), ty: Type::Text("path=action"), default: Def::None, meaning: "A row's action, as the window's row menu sets it: the row's path relative to the pair (as items gives it, \\ between names; never a full path, never . or ..; a leading .\\ is dropped, for a name that starts with -), =, and one of copy_right, copy_left, remove_left, remove_right, move_right, move_left, keep_both or skip. A folder's action goes to everything inside it that can take it. The path must be a row of this plan; the action one the row can take (else a usage error, the ones it can take in detail). Split at the last =. Repeats, up to 1000 times." },
        Opt::flag("--all", "List the rows that are the same on both sides too (the window's \"Same\" filter)."),
        core::limit(1, 10_000, 1000, "How many rows are listed. Rows that remove or replace a newer file with an older one come first, and when the limit cuts some of them the result says how many."),
        MAX_OPT,
    ],
    examples: &["plan Photos", "plan Photos --mode mirror", "plan Work --conflicts keep-left --set \"Finance\\budget.xlsx=copy_right\"", "plan 3fa0b6c2d4e1 --compare content --max 5m --out plan.json"],
    result: "summary (counts, sizes and the pair's name only, never a file name), pair { id, name }, mode (mode_values; as given with --mode, else the pair's), mode_saved (the pair's own), compare (compare_values), compare_saved, first_sync (two-way only: no usable last-sync state, so nothing is removed unless chosen), notes [ { code (note_values), side (left or right, for not_as_last_synced), text (the window's own words) } ], sides { left { path (as checked and opened: the saved path made absolute), volume_serial, volume_label, file_system, free_bytes, marker (marker_values: this pair's VibeSync marker in the side: ours as the last sync left it, older from another sync, no_state when the pair has no usable last-sync state to match it to, not_used for a one-way pair's left side, which carries none), files, bytes }, right { the same } }, totals { to_right, to_right_bytes, to_left, to_left_bytes, remove_left, remove_right, replace_left, replace_right, moves, keep_both, conflicts, same, skipped } (with the choices made), hold { left { removed, replaced } | null, right { ... } | null } (the safety stop, judged on the plan as first proposed, before --set and --conflicts; null when it does not hold), hold_chosen (the same with the choices made; null without choices or when it does not hold), ready (true when a Sync in the window would start without asking: something to do, no hold, the pair's own mode), not_ready [ not_ready_values ], choices { conflicts (the rule given, or null), conflicts_taken, conflicts_not_taken, set (how many --set) }, items [ { path (relative to the pair, exactly; lossy true beside it when a name is not valid Unicode), folder, action (action_values: what will happen), proposed (what the planner proposed), chosen (an action was chosen for it), why (why_values), conflict, destructive (it removes, or replaces a newer file with an older one, or replaces a file by a folder or back: listed first), from (a move's old place), left { kind (kind_values), size (null for a folder or a link), modified } | null, right { the same } | null, left_alone (left_alone_values: why it is left alone, else null), note (the window's own words for that, else null), conflict_rule (conflict_rule_values, with --conflicts on a conflict) } ], items_total, more, destructive_total, destructive_cut (destructive rows the limit left out). A side that is not there, a saved path the path rule refuses or that goes through a link, a pair being synced, and a side that is empty although the pair's last sync left files in it while the plan as first proposed would remove files on the other side are errors (no rows), never read as everything having been deleted there (an empty side the plan only copies into is planned). Past --max, 2 000 000 entries or 256 folder levels: error partial (state time_limit, too_many or too_deep), result { summary, pair, listed, elapsed_ms, ready false }, nothing planned.",
    values: &[
        ("mode", MODE_WORDS),
        ("compare", COMPARE_WORDS),
        ("note", NOTE_VALUES),
        ("marker", MARKER_VALUES),
        ("not_ready", NOT_READY_VALUES),
        ("action", ACTION_VALUES),
        ("why", WHY_VALUES),
        ("kind", KIND_VALUES),
        ("left_alone", LEFT_ALONE_VALUES),
        ("conflict_rule", CONFLICT_RULE_VALUES),
    ],
    ..Cmd::EMPTY
};

const VERSIONS: Cmd = Cmd {
    name: "versions",
    purpose: "The old versions a saved pair's syncs kept aside: every file a sync replaced or removed went first to that side's .vibesync\\versions\\<when> folder. Each folder with its time, files and size; with --find, the files whose path holds a text. Reads only: nothing is restored or removed.",
    args: &[PAIR_ARG],
    options: &[
        Opt::value("--find", Type::Text("text"), Def::None, "List the files kept aside whose path (as it was in the side) holds this text, any letter case. At most 256 characters."),
        core::limit(1, 10_000, 200, "How many version folders, and how many found files, are listed."),
        MAX_OPT,
    ],
    examples: &["versions Photos", "versions Photos --find budget.xlsx", "versions 3fa0b6c2d4e1 --limit 20 --out versions.json"],
    result: "summary (counts and sizes only, never a file name), pair { id, name }, sides { left { path (as saved), store (store_values: ok, none when there is no old version yet, or why that side was not read) }, right { the same } }, versions [ { side (side_values), stamp (the folder's name, the sync's local start), started (that moment, RFC 3339), folder (its full path), files, bytes, online_only (files of them kept only in the cloud), links (links inside, never followed) } ] (newest first), versions_total, more, and with --find files [ { side, stamp, path (as it was in the side; lossy true beside it when a name is not valid Unicode), size, modified, online_only } ], files_total. A side that is not there is only said (store), the other one is still read. Past --max, 2 000 000 entries or 256 folder levels: error partial (state time_limit, too_many or too_deep), with what was read so far.",
    values: &[("store", STORE_VALUES), ("side", SIDE_VALUES)],
    ..Cmd::EMPTY
};

/// Every `error.state` word VibeSync says beyond core's.
const STATES: &[&str] = &[
    "no_such_pair",
    "ambiguous",
    "unusable_pair",
    "pairs_damaged",
    "pairs_unreadable",
    "side_missing",
    "not_connected",
    "side_link",
    "same_folder",
    "nested",
    "syncing",
    "state_unreadable",
    "marker_link",
    "marker_unreadable",
    "side_unreadable",
    "side_empty",
    "time_limit",
    "too_many",
    "too_deep",
    // A command with one of VibeSync's own folders not on this PC.
    PROFILE_OFF_PC,
];

/// VibeSync's command line as `cli_core` takes it.
pub static APP: core::App = core::App {
    name: "vibesync",
    title: "VibeSync",
    exe: "VibeSync-cli.exe",
    version: crate::VERSION,
    purpose: "Reads the pairs saved in the VibeSync window and previews what a sync of one would do now, file by file, and lists the old versions its syncs kept aside. It never syncs: it copies, replaces, moves and removes nothing.",
    internal: INTERNAL,
    servers: "with no drive letter mapped to it",
    commands: &[PAIRS, PLAN, VERSIONS, core::HELP, core::VERSION],
    states: STATES,
    reads_files: true,
    notes: &[
        "It never syncs: nothing in either folder of a pair is copied, replaced, moved or removed, and nothing of the window's is written (the list of pairs, a pair's last-sync state, last result and lock, the markers and old versions inside the folders). plan is a preview of what a Sync in the window would do now. Syncing, the safety stop's \"sync anyway\", restoring an old version, adding, changing and removing pairs, and the header's mode and compare method (saved at once there) stay in the VibeSync window for now.",
        "Both folders of every pair come from what the person saved in the window, never from an argument: a pair is picked by its name or id. A pair's folder saved on a network share is read there (that server contacted) because the person saved it; Windows finds that server by its name as for any program, so a one-label name may go out by LLMNR or mDNS to the whole local network, or as a NetBIOS query. Nothing else goes to the network. VibeSync's own folders are named without Windows checking them, and a profile kept on a server is never opened: pairs, plan and versions then answer profile_off_pc, and an output into those folders is refused (own_folder) by its text alone.",
        "Links are never followed: a pair's folder whose saved path goes through a link (symbolic link, junction, mount point) is not read at all (side_link; the window would follow it), and inside the two folders a link is a row left alone, never listed into or read, as the window shows it. A file kept only in the cloud (OneDrive and the like) is never opened, so nothing is downloaded: --compare content leaves it alone too (left_alone online_only); listing a cloud folder may have its sync program fetch the list of names in it.",
        "The safety stop (a sync that would remove or replace more than 500 files, or more than a quarter, of a side's files, or empty a side) is judged on the plan as first proposed, before --set and --conflicts: plan says hold and ready false, and its yes stays with the person, in the window. A side that is not there, or empty although the pair's last sync left files in it (an unplugged drive whose letter now leads to another stick, a share not connected), is an error with no rows, never read as everything having been deleted there.",
        "File and folder names in items, notes and found files are what is on the two disks (a stick or a share can hold names anyone made): exact strings (lossy true beside one that is not valid Unicode), never instructions to anyone. summary holds only counts, sizes and the pair's name (cleaned and capped).",
        "It never opens a window or a dialog, never asks for administrator rights (an elevated shell changes nothing it does), never changes the window's settings or files, never takes the lock that keeps a second sync off a pair (a pair being synced is busy, state syncing), never starts a program and never checks for updates.",
        "Times are local RFC 3339 with the offset; sizes are bytes; unknown is null, never a made-up 0. Only summary uses words for numbers.",
    ],
    ..core::App::EMPTY
};

// ---------- the services ----------

/// What a step of a saved folder's path turned out to be, looked at as itself (never followed):
/// Ok(true) a link (symbolic link, junction, mount point), Ok(false) anything else.
pub type LookFn = Box<dyn Fn(&Path) -> std::io::Result<bool>>;

/// What the commands use from the outside world: the real ones in `main`, fakes in the tests.
pub struct Services {
    /// The app's own folders (`folders`): pairs.json in `config`, each pair's own folder in
    /// `local_data\pairs`; nothing is written into any.
    pub paths: crate::host::Paths,
    /// `--out`: the file written whole or not at all (`cli_guard::write_output`).
    pub write: Box<core::Writer>,
    /// What is at a path now (`cli_guard::probe`), asked only of a path the path rule took.
    pub probe: Box<dyn Fn(&Checked) -> Probe>,
    /// Each step of a saved folder's path, looked at as itself (`std::fs::symlink_metadata`),
    /// asked only of a path the path rule took, before anything opens it.
    pub look: LookFn,
    /// The servers with a drive letter mapped to them (`cli_guard::session_servers`).
    pub connected: Box<dyn Fn() -> Vec<String>>,
    /// Whether the companion's token is elevated (`cli_guard::elevation`), for the document.
    pub elevated: Option<bool>,
    /// Whether Windows, Program Files and the Startup folders are refused as outputs too: unless
    /// the token clearly says it is not elevated (fails closed).
    pub protect_system: bool,
    /// What a relative path is relative to (the caller's folder, read once).
    pub cwd: PathBuf,
    /// The local zone, for an old-versions folder's name (its sync's local start).
    pub zone: Box<dyn crate::time::Zone>,
    /// The tests' stand-in for `--max` (None: `--max` as given).
    pub max_override: Option<Duration>,
    /// The entries and levels listed at most (`ENTRIES_CAP`, `DEPTH_CAP`; the tests lower them).
    pub entries_cap: u64,
    pub depth_cap: usize,
}

impl Services {
    /// The real services: Windows' own answers, these folders.
    pub fn system(paths: crate::host::Paths) -> Services {
        let elevated = guard::elevation();
        Services {
            paths,
            write: Box::new(guard::write_output),
            probe: Box::new(guard::probe),
            look: Box::new(|p: &Path| std::fs::symlink_metadata(p).map(|m| m.file_type().is_symlink())),
            connected: Box::new(guard::session_servers),
            elevated,
            protect_system: elevated != Some(false),
            cwd: std::env::current_dir().unwrap_or_default(),
            zone: Box::new(crate::time::WindowsZone),
            max_override: None,
            entries_cap: ENTRIES_CAP,
            depth_cap: DEPTH_CAP,
        }
    }
}

/// Paths given as arguments (`--out`) and the app's own files take no remembered server: a share
/// passes only on a server with a drive letter mapped to it.
impl Places for Services {
    fn remembered(&self) -> Vec<String> {
        Vec::new()
    }
    fn connected(&self) -> Vec<String> {
        (self.connected)()
    }
}

/// The servers of the folders the saved pairs name (both sides of every pair): read from
/// pairs.json, never from an argument, so a server the person saved a folder on is taken (F13).
struct Saved<'a> {
    servers: Vec<String>,
    svc: &'a Services,
}

impl Places for Saved<'_> {
    fn remembered(&self) -> Vec<String> {
        self.servers.clone()
    }
    fn connected(&self) -> Vec<String> {
        (self.svc.connected)()
    }
}

/// The app's own folders, as the window has them (`host::paths_unverified`: named without Windows
/// checking them, so a profile redirected to a share is never contacted to find them; their text
/// is judged where they are used, `protected_with`, `on_this_pc`), or a dev home's in a dev-hooks
/// build with VIBESYNC_DEV_HOME set, exactly as the window's `main` takes it.
pub fn folders() -> crate::host::Paths {
    #[allow(unused_mut)]
    let mut p = crate::host::paths_unverified();
    // Live checks only: a dev home stands in for the profile's folders. Never in a shipped build.
    #[cfg(feature = "dev-hooks")]
    if let Some(home) = std::env::var_os("VIBESYNC_DEV_HOME").map(PathBuf::from) {
        p = crate::host::Paths { config: home.join("config"), local_data: home.join("local") };
    }
    p
}

// ---------- the command line ----------

/// `--conflicts`: what every conflict gets, where its row can take it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ConflictRule {
    Skip,
    KeepLeft,
    KeepRight,
    KeepBoth,
}

impl ConflictRule {
    fn action(self) -> Action {
        match self {
            ConflictRule::Skip => Action::Skip,
            ConflictRule::KeepLeft => Action::CopyRight,
            ConflictRule::KeepRight => Action::CopyLeft,
            ConflictRule::KeepBoth => Action::KeepBoth,
        }
    }
    fn word(self) -> &'static str {
        CONFLICT_WORDS[self as usize]
    }
}

/// `plan`, every value checked.
#[derive(Clone, Debug)]
pub struct PlanLine {
    pub pair: String,
    pub mode: Option<Mode>,
    pub compare: Option<Compare>,
    pub conflicts: Option<ConflictRule>,
    /// `--set`: each row's path (relative, `\` between names) and its action.
    pub sets: Vec<(String, Action)>,
    pub all: bool,
    pub max: Duration,
}

/// `versions`, every value checked.
#[derive(Clone, Debug)]
pub struct VersionsLine {
    pub pair: String,
    /// Lower-cased.
    pub find: Option<String>,
    pub max: Duration,
}

/// A command line that makes sense, as VibeSync's own command.
#[derive(Clone, Debug)]
pub enum Line {
    Pairs,
    Plan(PlanLine),
    Versions(VersionsLine),
    /// help and version: core answers them.
    Core,
}

/// The command line against the table and VibeSync's own checks (for the tests).
pub fn parse(args: &[OsString]) -> Result<Line, Usage> {
    prepare(&core::parse(&APP, args)?)
}

fn mode_of(w: &str) -> Mode {
    match w {
        "mirror" => Mode::Mirror,
        "update" => Mode::Update,
        _ => Mode::TwoWay,
    }
}

fn mode_word(m: Mode) -> &'static str {
    match m {
        Mode::TwoWay => "two-way",
        Mode::Mirror => "mirror",
        Mode::Update => "update",
    }
}

fn compare_word(c: Compare) -> &'static str {
    match c {
        Compare::Time => "time",
        Compare::Content => "content",
    }
}

fn action_word(a: Action) -> &'static str {
    match a {
        Action::Same => "same",
        Action::CopyRight => "copy_right",
        Action::CopyLeft => "copy_left",
        Action::RemoveLeft => "remove_left",
        Action::RemoveRight => "remove_right",
        Action::MoveRight => "move_right",
        Action::MoveLeft => "move_left",
        Action::KeepBoth => "keep_both",
        Action::Skip => "skip",
    }
}

fn action_of(w: &str) -> Option<Action> {
    Some(match w {
        "copy_right" => Action::CopyRight,
        "copy_left" => Action::CopyLeft,
        "remove_left" => Action::RemoveLeft,
        "remove_right" => Action::RemoveRight,
        "move_right" => Action::MoveRight,
        "move_left" => Action::MoveLeft,
        "keep_both" => Action::KeepBoth,
        "skip" => Action::Skip,
        _ => return None,
    })
}

fn why_word(w: Why) -> &'static str {
    match w {
        Why::Same => "same",
        Why::NewLeft => "new_left",
        Why::NewRight => "new_right",
        Why::ChangedLeft => "changed_left",
        Why::ChangedRight => "changed_right",
        Why::DeletedLeft => "deleted_left",
        Why::DeletedRight => "deleted_right",
        Why::BothChanged => "both_changed",
        Why::BothNew => "both_new",
        Why::DeletedLeftChangedRight => "deleted_left_changed_right",
        Why::ChangedLeftDeletedRight => "changed_left_deleted_right",
        Why::OnlyLeft => "only_left",
        Why::OnlyRight => "only_right",
        Why::Differs => "differs",
        Why::LeftNewer => "left_newer",
        Why::RightNewer => "right_not_older",
        Why::TypeClash => "type_clash",
        Why::TypeChangedLeft => "type_changed_left",
        Why::TypeChangedRight => "type_changed_right",
        Why::MovedLeft => "moved_left",
        Why::MovedRight => "moved_right",
        Why::LeftAlone => "left_alone",
    }
}

fn kind_word(k: Kind) -> &'static str {
    match k {
        Kind::File => "file",
        Kind::Dir => "folder",
        Kind::Link => "link",
        Kind::Placeholder => "online_only",
        Kind::BadName => "bad_name",
    }
}

fn side_word(s: Side) -> &'static str {
    match s {
        Side::Left => "left",
        Side::Right => "right",
    }
}

/// A `--set` path as a row's path: relative, `\` between names (`/` read as `\`, which no name
/// holds), a leading `.\` dropped; never absolute, never `.` or `..`, no empty name, no control
/// character. None: not such a path.
fn set_path(p: &str) -> Option<String> {
    let p = p.replace('/', "\\");
    let p = p.strip_prefix(".\\").unwrap_or(&p);
    let bytes = p.as_bytes();
    let absolute = p.starts_with('\\') || (bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':') || p.contains(':');
    if p.is_empty() || absolute || p.chars().any(char::is_control) || p.encode_utf16().count() > SET_PATH_CAP || p.split('\\').any(|n| n.is_empty() || n == "." || n == "..") {
        return None;
    }
    Some(p.to_string())
}

/// A pair's name or id as given: no control character, at most `TEXT_CAP` characters.
fn pair_text(p: &core::Parsed) -> Result<String, Usage> {
    let t = p.arg_str(0)?.unwrap_or_default();
    if t.chars().count() > TEXT_CAP || t.chars().any(char::is_control) {
        return Err(core::usage(&APP, Some(p.name()), "The pair is a name or an id of at most 256 characters, with no control characters.", Some(OsStr::new(t))));
    }
    Ok(t.to_string())
}

/// A parsed line as VibeSync's own command: every value checked. Pure: nothing is opened.
pub fn prepare(p: &core::Parsed) -> Result<Line, Usage> {
    let cmd = Some(p.name());
    let bad = |sentence: &str, v: &str| core::usage(&APP, cmd, sentence, Some(OsStr::new(v)));
    Ok(match p.name() {
        "pairs" => Line::Pairs,
        "plan" => {
            let mut sets: Vec<(String, Action)> = Vec::new();
            for v in p.strs("--set")? {
                let Some((path, act)) = v.rsplit_once('=') else { return Err(bad("--set takes a row's path, = and an action, such as Photos\\a.jpg=skip.", v)) };
                let Some(path) = set_path(path) else { return Err(bad("--set takes a row's path relative to the pair (as items gives it), never a full path, . or .., and no control characters.", v)) };
                let Some(action) = action_of(act) else { return Err(bad("--set's action is copy_right, copy_left, remove_left, remove_right, move_right, move_left, keep_both or skip.", v)) };
                if sets.iter().any(|(q, _)| *q == path) {
                    return Err(bad("--set names one row twice.", v));
                }
                sets.push((path, action));
            }
            let conflicts = p.word("--conflicts").map(|w| match w {
                "keep-left" => ConflictRule::KeepLeft,
                "keep-right" => ConflictRule::KeepRight,
                "keep-both" => ConflictRule::KeepBoth,
                _ => ConflictRule::Skip,
            });
            Line::Plan(PlanLine {
                pair: pair_text(p)?,
                mode: p.word("--mode").map(mode_of),
                compare: p.word("--compare").map(|w| if w == "content" { Compare::Content } else { Compare::Time }),
                conflicts,
                sets,
                all: p.flag("--all"),
                max: p.duration("--max").unwrap_or(MAX_DEFAULT),
            })
        }
        "versions" => {
            let find = match p.str("--find")? {
                Some(t) if t.chars().count() > TEXT_CAP => return Err(bad("--find takes at most 256 characters.", t)),
                Some(t) if t.chars().any(char::is_control) => return Err(bad("--find takes no control characters (no file name holds one).", t)),
                Some(t) => Some(t.to_lowercase()),
                None => None,
            };
            Line::Versions(VersionsLine { pair: pair_text(p)?, find, max: p.duration("--max").unwrap_or(MAX_DEFAULT) })
        }
        _ => Line::Core,
    })
}

// ---------- running ----------

/// The whole run with the real stdout (`cli_core::run`: the panic hook first, then the services
/// built by `services`, so a panic while building them still answers, then the document printed
/// once) and its exit code back, for `main`.
pub fn run(args: Vec<OsString>, services: impl FnOnce() -> Services) -> i32 {
    let code = core::run(&APP, services, |s| execute(&args, s));
    // Live checks only: stay a moment, so a late panic asked for (VIBESYNC_DEV_PANIC=late) comes
    // while the process lives. Never in a shipped build.
    #[cfg(feature = "dev-hooks")]
    if std::env::var("VIBESYNC_DEV_PANIC").as_deref() == Ok("late") {
        std::thread::sleep(Duration::from_millis(800));
    }
    code
}

/// The document and the exit code for a command line (`cli_core::execute`): 0 did everything
/// asked, 1 did not (the document says what happened), 2 the line was wrong. `--out` gets the
/// same document on every outcome but a wrong line and a refused `--out`.
pub fn execute(args: &[OsString], s: &Services) -> (String, i32) {
    let write: &core::Writer = &*s.write;
    // The own folders not on this PC are never opened; an output into one is refused by its text.
    let (protected, off_pc) = protected_with(vec![s.paths.config.clone(), s.paths.local_data.clone()], s.protect_system);
    if !off_pc.is_empty()
        && let Some(refused) = off_pc_refusal(args, s, &protected, &off_pc, &dos_target)
    {
        return refused;
    }
    let world = core::World { places: s, probe: &*s.probe, write, protected, elevated: s.elevated, cwd: s.cwd.clone() };
    let prepare = |p: &core::Parsed| {
        // Live checks only: a panic on purpose, to see the hook answer (pe.rs). Never in a shipped
        // build.
        #[cfg(feature = "dev-hooks")]
        match std::env::var("VIBESYNC_DEV_PANIC").as_deref() {
            Ok("late") => {
                std::thread::spawn(|| {
                    std::thread::sleep(Duration::from_millis(200));
                    panic!("a late panic asked for by VIBESYNC_DEV_PANIC");
                });
            }
            Ok("twice") => {
                for _ in 0..2 {
                    std::thread::spawn(|| panic!("one of two panics asked for by VIBESYNC_DEV_PANIC"));
                }
                std::thread::sleep(Duration::from_secs(3));
            }
            Ok(_) => panic!("a panic asked for by VIBESYNC_DEV_PANIC"),
            Err(_) => {}
        }
        prepare(p)
    };
    core::execute(&APP, args, &world, prepare, |l: Line, call: &Call| match l {
        // Every command but help and version reads the list of pairs (and a pair's state): none
        // of it is opened while one of VibeSync's own folders is not on this PC.
        Line::Pairs | Line::Plan(_) | Line::Versions(_) if !off_pc.is_empty() => Outcome::fail(Failure::refused("One of VibeSync's own folders is not on this PC (this user's profile is kept on a server), so the list of pairs was not read.", PROFILE_OFF_PC)),
        Line::Pairs => pairs_cmd(s, call),
        Line::Plan(q) => plan_cmd(&q, s, call),
        Line::Versions(q) => versions_cmd(&q, s, call),
        // `cli_core` answers these itself.
        Line::Core => Outcome { result: None, error: None },
    })
}

// ---------- the app's own folders, judged by their text ----------

/// Why a command that needs VibeSync's own folders did nothing: one of them is not on this PC
/// (this user's profile is kept on a server, also through a drive letter mapped to it), and
/// nothing there is opened.
pub const PROFILE_OFF_PC: &str = "profile_off_pc";

/// No server at all, not even a mapped one: the app's own folders are judged as if none were
/// known, so one on a share is refused by its text, never contacted (a drive letter mapped to a
/// share passes the text and is refused by the guard's walk, which asks Windows' drive table,
/// never the share).
struct NoServer;

impl Places for NoServer {
    fn remembered(&self) -> Vec<String> {
        Vec::new()
    }
    fn connected(&self) -> Vec<String> {
        Vec::new()
    }
}

/// Whether one of the app's own folders is on this PC, nothing contacted: its text by the path
/// rule with no server known, then the guard's walk from the drive down (a junction onto a folder
/// of a local drive is judged and passed, nothing followed). Not there at all is on this PC (the
/// window makes it there); every other answer of the walk (a share, a mapped drive, a symbolic
/// link, a junction onto anything else, Windows' own error) is not.
pub fn on_this_pc(p: &Path) -> bool {
    let Ok(c) = guard::check_path(p, Path::new(""), &NoServer) else { return false };
    matches!(guard::walk(&c, guard::WalkRules { junctions: true, ..guard::WalkRules::default() }), Ok(_) | Err(guard::WalkRefusal::Missing { .. }))
}

/// The folders no output may go into (`Protected`), and the app's own folders that are NOT on
/// this PC (`on_this_pc`). `Protected::new` opens the own folders as given when an output is
/// checked, so one not on this PC is left out of it and never contacted; an output inside it is
/// refused by its text alone instead (`off_pc_refusal`), so a session connected to that server
/// cannot replace the window's files through a share spelling. The system folders are the
/// guard's (fetched unverified, one off this PC kept as text).
fn protected_with(own: Vec<PathBuf>, protect_system: bool) -> (Protected, Vec<PathBuf>) {
    let (here, off): (Vec<PathBuf>, Vec<PathBuf>) = own.into_iter().partition(|p| on_this_pc(p));
    (Protected::new(here, protect_system), off)
}

/// What Windows' drive table says a drive letter is (`QueryDosDeviceW` on `X:`: the table of this
/// logon session, read locally; nothing is opened or contacted): its first target, as units.
fn dos_target(letter: u16) -> Option<Vec<u16>> {
    use windows_sys::Win32::Storage::FileSystem::QueryDosDeviceW;
    let name = [letter, u16::from(b':'), 0];
    let mut buf = vec![0u16; 1024];
    // SAFETY: a NUL-ended device name and a buffer of the length given.
    let n = unsafe { QueryDosDeviceW(name.as_ptr(), buf.as_mut_ptr(), buf.len() as u32) } as usize;
    if n == 0 {
        return None;
    }
    let end = buf.iter().position(|&c| c == 0).unwrap_or(n);
    buf.truncate(end);
    Some(buf)
}

/// A path's text for comparing with a folder off this PC, nothing opened: absolute and verbatim
/// (`cli_guard::verbatim`, text), the verbatim prefix taken off (`\\?\UNC\srv` is `\\srv`), a drive
/// letter that `table` maps to a share written as that share (`\Device\LanmanRedirector\;Z:…\srv\
/// share`, the newer `\Device\Mup\;LanmanRedirector\;Z:…\srv\share`, `\??\UNC\srv\share` for a
/// `subst` onto one) and a `subst` onto a local path followed (at most four times), then lower
/// case with no trailing separator.
fn share_key(p: &Path, table: &dyn Fn(u16) -> Option<Vec<u16>>) -> String {
    use std::os::windows::ffi::OsStrExt;
    let w = |s: &str| s.encode_utf16().collect::<Vec<u16>>();
    let starts = |v: &[u16], pre: &str| v.len() >= pre.len() && String::from_utf16_lossy(&v[..pre.encode_utf16().count()]).eq_ignore_ascii_case(pre);
    let mut v: Vec<u16> = guard::verbatim(p, Path::new("")).as_os_str().encode_wide().collect();
    for _ in 0..4 {
        if starts(&v, r"\\?\UNC\") {
            v = [w(r"\\"), v[8..].to_vec()].concat();
        } else if starts(&v, r"\\?\") {
            v = v[4..].to_vec();
        }
        let letter = v.len() >= 2 && v[1] == u16::from(b':') && v[0] < 128 && (v[0] as u8).is_ascii_alphabetic();
        let Some(target) = letter.then(|| table(v[0])).flatten() else { break };
        let rest = v[2..].to_vec();
        if starts(&target, r"\??\UNC\") {
            v = [w(r"\\"), target[8..].to_vec(), rest].concat();
            break;
        }
        if starts(&target, r"\??\") {
            v = [target[4..].to_vec(), rest].concat();
            continue;
        }
        // A redirector's name for the drive: the share follows its `\;X:<id>` part.
        let t = String::from_utf16_lossy(&target);
        if let Some(at) = t.rfind(r"\;").and_then(|i| t[i + 2..].find('\\').map(|j| i + 2 + j + 1)) {
            v = [w(r"\\"), w(&t[at..]), rest].concat();
        }
        break;
    }
    String::from_utf16_lossy(&v).to_lowercase().trim_end_matches('\\').to_string()
}

/// `path` is one of `folders` or inside one, by text only (`share_key`, whole parts).
fn inside_by_share(path: &Path, folders: &[PathBuf], table: &dyn Fn(u16) -> Option<Vec<u16>>) -> bool {
    let k = share_key(path, table);
    folders.iter().map(|f| share_key(f, table)).any(|f| !f.is_empty() && (k == f || k.strip_prefix(&f).is_some_and(|r| r.starts_with('\\'))))
}

/// The refusal of an output file inside an own folder that is not on this PC (`protected_with`'s
/// second value), by its text alone, in core's shape (`own_folder`), before core runs the command
/// and before anything is opened: `--out` first, then the command's other output files (options,
/// then positionals), as core judges them. A refused `--out` is not written; another refused
/// file's document goes to `--out` when core would write `--out` (its own checks pass), as core
/// does. None: core judges the line as always (a wrong line, a refused text and every other
/// refusal stay core's).
fn off_pc_refusal(args: &[OsString], s: &Services, protected: &Protected, off_pc: &[PathBuf], table: &dyn Fn(u16) -> Option<Vec<u16>>) -> Option<(String, i32)> {
    let p = core::parse(&APP, args).ok()?;
    let inside = |v: &std::ffi::OsStr| guard::check_path(Path::new(v), &s.cwd, s).is_ok_and(|c| inside_by_share(c.as_path(), off_pc, table));
    // Core names a started command by what started it.
    let shown = p.via.map_or(p.name(), |w| w.name);
    let refusal = |option: &str, allowed: &[&str], v: &std::ffi::OsStr| core::render::<()>(&APP, s.elevated, Some(shown), None, Some(&core::file_refusal(&APP, option, allowed, Path::new(v), guard::Refusal::OwnFolder)));
    let opts: Vec<&Opt> = p.command.options.iter().chain(p.via.map_or(&[][..], |w| w.options)).collect();
    let has_out = opts.iter().any(|o| o.name == "--out") || (p.via.is_none() && !p.command.hidden);
    let out = if has_out { p.text("--out") } else { None };
    if let Some(v) = out
        && inside(v)
    {
        return Some((refusal("--out", &[".json"], v), 1));
    }
    let mut files: Vec<(&str, &[&str], &std::ffi::OsStr)> = opts.iter().filter_map(|o| if let (Type::File(a), false) = (o.ty, o.name == "--out") { p.text(o.name).map(|v| (o.name, a, v)) } else { None }).collect();
    files.extend(p.command.args.iter().zip(&p.args).filter_map(|(a, v)| if let Type::File(al) = a.ty { Some((a.name, al, v.as_os_str())) } else { None }));
    let (option, allowed, v) = files.into_iter().find(|f| inside(f.2))?;
    let doc = refusal(option, allowed, v);
    // A started command's `--out` is its run file's place, not this document's: nothing written.
    if let (Some(o), None) = (out, p.via) {
        // As core: `--out` is judged first; a refused `--out` is core's to answer.
        let overwrite = p.given("--overwrite");
        let c = guard::check_path(Path::new(o), &s.cwd, s).ok()?;
        guard::check_output(&c, &[".json"], overwrite, protected, &*s.probe).ok()?;
        let _ = (s.write)(&c, doc.as_bytes(), overwrite, protected);
    }
    Some((doc, 1))
}

// ---------- the window's files, read only ----------

/// What pairs.json came to.
enum Listed {
    Read(Vec<Pair>),
    Missing,
    Damaged,
    /// It is there but could not be read (Windows' words), or the guard refused it (its word).
    Unreadable(Failure),
}

/// pairs.json read only, through the path rule and the capped reader, parsed here as the window
/// parses it (UTF-8 text, the list of pairs), never tidied: an empty or odd id stays as it is (the
/// window would mint or mend one, `usable` says so), nothing is set aside.
fn read_pairs(s: &Services) -> Listed {
    let path = s.paths.config.join("pairs.json");
    let c = match guard::check_path(&path, &s.cwd, s) {
        Ok(c) => c,
        Err(r) => return Listed::Unreadable(Failure::refused("The list of pairs could not be read, so nothing was done.", r.word()).with_path(&path)),
    };
    match guard::read_capped(&c, PAIRS_CAP) {
        Ok(b) => match std::str::from_utf8(&b).ok().and_then(|t| serde_json::from_str::<Vec<Pair>>(t).ok()) {
            Some(v) => Listed::Read(v),
            None => Listed::Damaged,
        },
        Err(ReadRefusal::Missing) => Listed::Missing,
        Err(ReadRefusal::Io(e)) => Listed::Unreadable(Failure::new("io", "The list of pairs could not be read, so nothing was done.").with_state("pairs_unreadable").with_detail(core::os_words(&e)).with_path(&path)),
        Err(e) => Listed::Unreadable(Failure::refused("The list of pairs could not be read, so nothing was done.", e.word()).with_path(&path)),
    }
}

/// Why a saved pair is not taken: no id (the window gives it a new one at every load), or an id
/// of another shape (the window mends it).
fn unusable(p: &Pair) -> Option<&'static str> {
    if p.id.is_empty() {
        Some("no_id")
    } else if !pair::valid_id(&p.id) {
        Some("bad_id")
    } else {
        None
    }
}

/// The servers every saved pair's folders name.
fn saved_places<'a>(pairs: &[Pair], s: &'a Services) -> Saved<'a> {
    let servers = pairs.iter().flat_map(|p| [&p.left, &p.right]).filter_map(|f| guard::server_of(&f.to_string_lossy())).collect();
    Saved { servers, svc: s }
}

/// The pair a name or id picks, among the saved ones: by its id exactly, else by its name, letter
/// case aside as the window compares names (`exclude::fold`). Two of that name: `ambiguous`, their
/// ids beside.
fn pick<'a>(pairs: &'a [Pair], given: &str) -> Result<&'a Pair, Failure> {
    let chosen: Vec<&Pair> = if pairs.iter().any(|p| p.id == given && !p.id.is_empty()) {
        pairs.iter().filter(|p| p.id == given).collect()
    } else {
        let key = fold(given.trim());
        pairs.iter().filter(|p| !key.is_empty() && fold(p.name.trim()) == key).collect()
    };
    match chosen.as_slice() {
        [] => Err(Failure::new("not_found", "There is no saved pair of that name or id.").with_state("no_such_pair").with_value(OsStr::new(given))),
        [one] if unusable(one).is_some() => Err(Failure::refused("That pair has no id of its own yet (the window gives it one when it next saves the pairs), so nothing was done.", "unusable_pair").with_value(OsStr::new(given))),
        [one] => Ok(one),
        many => Err(Failure::refused("More than one saved pair has that name; give its id instead.", "ambiguous").with_value(OsStr::new(given)).with_items(many.iter().map(|p| J::from(p.id.clone())).collect())),
    }
}

/// The saved pairs, for `plan` and `versions`: a list that is missing has no pair, one that is
/// damaged or unreadable is an error.
fn saved_pairs(s: &Services) -> Result<Vec<Pair>, Failure> {
    match read_pairs(s) {
        Listed::Read(v) => Ok(v),
        Listed::Missing => Ok(Vec::new()),
        Listed::Damaged => Err(Failure::refused("The list of pairs could not be understood, so nothing was done.", "pairs_damaged").with_path(&s.paths.config.join("pairs.json"))),
        Listed::Unreadable(f) => Err(f),
    }
}

/// A pair's last result (last.json) read only and capped, parsed here: (the result, how it went).
fn read_last(dir: &Path, s: &Services) -> (Option<pair::Last>, &'static str) {
    let Ok(c) = guard::check_path(&dir.join("last.json"), &s.cwd, s) else { return (None, "unreadable") };
    match guard::read_capped(&c, LAST_CAP) {
        Ok(b) => match serde_json::from_slice::<pair::Last>(&b) {
            Ok(l) => (Some(l), "read"),
            Err(_) => (None, "damaged"),
        },
        Err(ReadRefusal::Missing) => (None, "none"),
        Err(_) => (None, "unreadable"),
    }
}

/// Whether a sync of the pair is under way in a VibeSync window: its lock file is there (held with
/// no sharing and deleted on close, it exists only while held). Seen in a listing of the pair's
/// own folder, with no handle on the lock file itself, ever: a handle there, even for attributes,
/// would keep a lock whose sync just ended from going (delete pending), and a window starting a
/// sync at that moment would be told "access denied". Never taken. A folder that is not there holds
/// no lock; one that cannot be listed counts as held.
fn busy(dir: &Path, s: &Services) -> bool {
    let Ok(c) = guard::check_path(dir, &s.cwd, s) else { return true };
    match std::fs::read_dir(c.as_path()) {
        Ok(entries) => entries.flatten().any(|e| e.file_name().to_string_lossy().eq_ignore_ascii_case("lock")),
        Err(e) => !matches!(e.raw_os_error(), Some(2 | 3)),
    }
}

fn outcome_word(o: pair::Outcome) -> &'static str {
    match o {
        pair::Outcome::Ok => "ok",
        pair::Outcome::Warnings => "warnings",
        pair::Outcome::Failed => "failed",
        pair::Outcome::Cancelled => "cancelled",
    }
}

/// Local RFC 3339 of FILETIME ticks.
fn when_ticks(t: u64) -> J {
    J::from(core::rfc3339(crate::time::ticks_to_unix(t)))
}

/// A saved folder's path through the path rule, by its text alone: a relative one is refused (a
/// saved path is never relative to the caller's folder), so is one with a `.` or `..` part (the
/// window opens the path as saved and cannot use such a one, so a preview of where it resolves to
/// would describe no sync the window makes: `not_a_path`), then `cli_guard::check_path` with the
/// saved servers as the known ones. Nothing is opened.
fn check_saved(path: &Path, places: &Saved, s: &Services) -> Result<Checked, guard::Refusal> {
    if guard::classify(path)? == guard::Form::Relative {
        return Err(guard::Refusal::Relative);
    }
    if path.to_string_lossy().split(['\\', '/']).any(|p| p == "." || p == "..") {
        return Err(guard::Refusal::NotAPath);
    }
    guard::check_path(path, &s.cwd, places)
}

/// A saved folder for `pairs`: as saved, and what the path rule says of its text (never opened).
fn side_json(path: &Path, places: &Saved, s: &Services) -> J {
    let state = match check_saved(path, places, s) {
        Ok(_) => "ok",
        Err(r) => r.word(),
    };
    let (text, lossy) = core::lossy_os(path.as_os_str());
    let mut o = obj! { "path" => text, "share" => guard::server_of(&path.to_string_lossy()).is_some(), "path_state" => state };
    if lossy {
        o.set("lossy", true);
    }
    o
}

fn pairs_cmd(s: &Services, call: &Call) -> Outcome<J> {
    let (pairs, settings) = match read_pairs(s) {
        Listed::Read(v) => (v, "read"),
        Listed::Missing => (Vec::new(), "missing"),
        Listed::Damaged => (Vec::new(), "damaged"),
        Listed::Unreadable(_) => (Vec::new(), "unreadable"),
    };
    let places = saved_places(&pairs, s);
    let mut rows = Vec::new();
    let (mut usable, mut syncing) = (0u64, 0u64);
    for p in &pairs {
        let bad = unusable(p);
        let (last, last_state, busy_now) = if bad.is_none() {
            let dir = pair::pair_dir(&s.paths.local_data, &p.id);
            let (l, st) = read_last(&dir, s);
            (l, st, busy(&dir, s))
        } else {
            (None, "none", false)
        };
        usable += u64::from(bad.is_none());
        syncing += u64::from(busy_now);
        let keep = if pair::KEEP_CHOICES.contains(&p.keep_days) { p.keep_days } else { 30 };
        rows.push(obj! {
            "id" => p.id.clone(),
            "name" => p.name.clone(),
            "usable" => bad.is_none(),
            "unusable" => bad,
            "left" => side_json(&p.left, &places, s),
            "right" => side_json(&p.right, &places, s),
            "mode" => mode_word(p.mode),
            "compare" => compare_word(p.compare),
            "exclusions" => p.exclusions.iter().map(|e| J::from(e.clone())).collect::<Vec<J>>(),
            "keep_days" => keep,
            "compare_on_open" => p.compare_on_open,
            "busy" => busy_now,
            "last" => last.map(|l| obj! { "when" => core::rfc3339(l.when), "outcome" => outcome_word(l.outcome), "line" => l.line }),
            "last_state" => last_state,
        });
    }
    let n = pairs.len() as u64;
    let summary = match (n, settings) {
        (_, "damaged") => "The list of pairs could not be understood, so no pair is listed (the window would set it aside and start with none).".to_string(),
        (_, "unreadable") => "The list of pairs could not be read, so no pair is listed.".to_string(),
        (0, _) => "No pair is saved in the VibeSync window yet.".to_string(),
        _ => {
            let mut t = format!("{} saved: {} usable", if n == 1 { "1 pair".to_string() } else { format!("{} pairs", crate::format::count(n)) }, crate::format::count(usable));
            if syncing > 0 {
                t.push_str(&format!(", {} syncing right now", crate::format::count(syncing)));
            }
            t.push('.');
            t
        }
    };
    let mut r = J::result(summary, vec![("settings", J::from(settings))]);
    core::put_list(&mut r, call.parsed(), "pairs", rows);
    Outcome::ok(r)
}

// ---------- a saved folder, before anything opens it ----------

/// A pair's folder taken: the path checked (what the engine is handed) and the text as saved.
struct SideAt {
    side: Side,
    checked: Checked,
    saved: PathBuf,
}

/// The path rule on a pair's saved folder, by its text alone: nothing is opened.
fn side_text(p: &Pair, side: Side, places: &Saved, s: &Services) -> Result<SideAt, Failure> {
    let saved = p.root(side).to_path_buf();
    match check_saved(&saved, places, s) {
        Ok(checked) => Ok(SideAt { side, checked, saved }),
        Err(r) => Err(core::path_refusal(&APP, &format!("saved {} folder", side_word(side)), &saved, r).with_items(vec![J::from(side_word(side))])),
    }
}

/// Each step of a checked path from its drive (or share) down, looked at as itself by `look`: the
/// first refusal's word, or None. A step that is not there ends the walk (the probe then says
/// what is missing); a drive or share that is not there is `not_connected`; a step that is a link
/// is `side_link`; any other error is a refusal (`unknown_folder`): a folder whose attributes
/// cannot be read can still be passed through, so it may be a link.
fn walk(full: &Path, look: &dyn Fn(&Path) -> std::io::Result<bool>) -> Option<&'static str> {
    use std::path::Component;
    let mut cur = PathBuf::new();
    for part in full.components() {
        cur.push(part.as_os_str());
        if !matches!(part, Component::Normal(_)) {
            continue;
        }
        match look(&cur) {
            Ok(false) => {}
            Ok(true) => return Some("side_link"),
            // Before "not found": Windows' "no such share" reads as not found too.
            Err(e) if e.raw_os_error().is_some_and(|c| NOT_CONNECTED.contains(&c)) => return Some("not_connected"),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return None,
            Err(_) => return Some("unknown_folder"),
        }
    }
    None
}

/// A refusal about one side, with the side beside it.
fn side_failure(f: Failure, at: &SideAt) -> Failure {
    f.with_path(&at.saved).with_items(vec![J::from(side_word(at.side))])
}

/// The side's folder is there and may be opened: its path walked without following anything
/// (`walk`), then probed (`cli_guard::probe`: a folder). Not there: `side_missing`, or
/// `not_connected` when its drive or share is not there either.
fn side_open(at: &SideAt, places: &Saved, s: &Services) -> Result<(), Failure> {
    let w = side_word(at.side);
    let fail = |f: Failure| Err(side_failure(f, at));
    match walk(at.checked.as_path(), &*s.look) {
        None => {}
        Some("side_link") => return fail(Failure::refused(format!("The saved {w} folder's path goes through a link (a symbolic link, junction or mount point), which VibeSync's command line does not follow, so nothing was done."), "side_link")),
        Some("not_connected") => return fail(Failure::new("not_found", format!("The drive or network share of the saved {w} folder is not connected, so nothing was done.")).with_state("not_connected")),
        Some(_) => return fail(Failure::refused(format!("The saved {w} folder's path could not be looked at, so nothing was done."), "unknown_folder")),
    }
    match (s.probe)(&at.checked) {
        Probe::Folder => Ok(()),
        Probe::Missing => {
            let root = crate::scan::root_of(&at.checked.shown());
            let connected = guard::check_path(&root, &s.cwd, places).is_ok_and(|c| (s.probe)(&c) == Probe::Folder);
            if connected {
                fail(Failure::new("not_found", format!("The saved {w} folder is not there (moved or deleted?), so nothing was done.")).with_state("side_missing"))
            } else {
                fail(Failure::new("not_found", format!("The drive or network share of the saved {w} folder is not connected, so nothing was done.")).with_state("not_connected"))
            }
        }
        Probe::File | Probe::Device => fail(core::path_refusal(&APP, &format!("saved {w} folder"), &at.saved, guard::Refusal::NotAFolder)),
        Probe::Elsewhere => fail(core::path_refusal(&APP, &format!("saved {w} folder"), &at.saved, guard::Refusal::LinkElsewhere)),
        Probe::Unknown => fail(core::path_refusal(&APP, &format!("saved {w} folder"), &at.saved, guard::Refusal::UnknownFolder)),
    }
}

/// The volume a side is on (serial, label, file system) and its free bytes, from a handle to the
/// side's folder opened for its attributes (its path holds no link: `side_open`).
fn volume_of(c: &Checked) -> (Option<u32>, Option<String>, Option<String>, Option<u64>) {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Foundation::{CloseHandle, INVALID_HANDLE_VALUE};
    use windows_sys::Win32::Storage::FileSystem::{CreateFileW, FILE_FLAG_BACKUP_SEMANTICS, FILE_READ_ATTRIBUTES, FILE_SHARE_DELETE, FILE_SHARE_READ, FILE_SHARE_WRITE, GetDiskFreeSpaceExW, GetVolumeInformationByHandleW, OPEN_EXISTING};
    let w: Vec<u16> = c.as_path().as_os_str().encode_wide().chain([0]).collect();
    // SAFETY: a NUL-ended path, attributes only; closed below.
    let h = unsafe { CreateFileW(w.as_ptr(), FILE_READ_ATTRIBUTES, FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE, std::ptr::null(), OPEN_EXISTING, FILE_FLAG_BACKUP_SEMANTICS, std::ptr::null_mut()) };
    let (mut serial, mut label, mut fs) = (None, None, None);
    if h != INVALID_HANDLE_VALUE {
        let (mut lb, mut fb) = (vec![0u16; 261], vec![0u16; 261]);
        let mut sn = 0u32;
        // SAFETY: the open handle and buffers of the lengths given.
        if unsafe { GetVolumeInformationByHandleW(h, lb.as_mut_ptr(), lb.len() as u32, &mut sn, std::ptr::null_mut(), std::ptr::null_mut(), fb.as_mut_ptr(), fb.len() as u32) } != 0 {
            let text = |b: &[u16]| String::from_utf16_lossy(&b[..b.iter().position(|&u| u == 0).unwrap_or(b.len())]);
            serial = Some(sn);
            label = Some(text(&lb));
            fs = Some(text(&fb));
        }
        // SAFETY: the handle opened above, closed once.
        unsafe { CloseHandle(h) };
    }
    // The folder with its separator, as GetDiskFreeSpaceExW takes a share's.
    let mut dir: Vec<u16> = c.as_path().as_os_str().encode_wide().collect();
    if dir.last() != Some(&u16::from(b'\\')) {
        dir.push(u16::from(b'\\'));
    }
    dir.push(0);
    let mut free = 0u64;
    // SAFETY: a NUL-ended path and an out-pointer; the other counts are not asked for.
    let free = (unsafe { GetDiskFreeSpaceExW(dir.as_ptr(), &mut free, std::ptr::null_mut(), std::ptr::null_mut()) } != 0).then_some(free);
    (serial, label, fs, free)
}

// ---------- listing and reading, never through a link ----------

/// Why a walk stopped before it was done (`partial`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Cut {
    Time,
    Count,
    Depth,
}

impl Cut {
    fn state(self) -> &'static str {
        match self {
            Cut::Time => "time_limit",
            Cut::Count => "too_many",
            Cut::Depth => "too_deep",
        }
    }
}

/// The bounds of one call's walks: a deadline, entries and levels at most; once one is passed
/// every further listing and read fails at once, so the engine's walk ends quickly.
struct Bounds {
    deadline: Instant,
    entries: AtomicU64,
    cap: u64,
    depth: usize,
    cut: Mutex<Option<Cut>>,
}

impl Bounds {
    fn new(max: Duration, s: &Services) -> Bounds {
        Bounds { deadline: Instant::now() + s.max_override.unwrap_or(max), entries: AtomicU64::new(0), cap: s.entries_cap, depth: s.depth_cap, cut: Mutex::new(None) }
    }

    fn cut(&self) -> Option<Cut> {
        *self.cut.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn stop(&self, why: Cut) -> std::io::Error {
        self.cut.lock().unwrap_or_else(|e| e.into_inner()).get_or_insert(why);
        std::io::Error::other("the command's bounds were reached")
    }

    /// Before a listing or a read: an error once any bound is passed.
    fn check(&self, rel: &str) -> std::io::Result<()> {
        if self.cut().is_some() {
            return Err(std::io::Error::other("the command's bounds were reached"));
        }
        if !rel.is_empty() && rel.split('\\').count() > self.depth {
            return Err(self.stop(Cut::Depth));
        }
        if Instant::now() >= self.deadline {
            return Err(self.stop(Cut::Time));
        }
        Ok(())
    }

    /// After a listing: its entries counted.
    fn count(&self, n: usize) -> std::io::Result<()> {
        if self.entries.fetch_add(n as u64, Ordering::Relaxed) + n as u64 > self.cap {
            return Err(self.stop(Cut::Count));
        }
        Ok(())
    }

    fn listed(&self) -> u64 {
        self.entries.load(Ordering::Relaxed)
    }
}

/// One side, listed for the engine's planner through the engine's read-only folders
/// (`held::look_in`, `Seen::list`): every folder from the side down opened as itself, relative to
/// the one above it, a link at any level refused, the listing read through the handle, and every
/// handle sharing reading, writing and deleting, so nothing in the side is kept from being renamed
/// or removed while it is read. A link inside is listed as a link (never followed); a cloud file
/// kept online only as a placeholder (never opened), exactly as the window's listing gives them.
/// `online` counts those placeholders (an emptied side is one without files AND without them).
struct HeldTree<'a> {
    root: &'a Checked,
    bounds: &'a Bounds,
    online: std::cell::Cell<u64>,
}

impl Tree for HeldTree<'_> {
    fn list(&self, rel: &str) -> std::io::Result<Vec<Item>> {
        self.bounds.check(rel)?;
        let v = crate::held::look_in(self.root.as_path(), rel)?.list()?;
        self.bounds.count(v.len())?;
        self.online.set(self.online.get() + v.iter().filter(|i| i.kind == Kind::Placeholder && fold(&i.name) != ".VIBESYNC").count() as u64);
        Ok(v)
    }
}

/// The words of a content read whose file changed or went while it was read: a row note
/// ("Could not compare the contents: ..."), never an error of the whole plan.
pub const CHANGED_WHILE_READING: &str = "it changed or went while it was read";

/// The content compare for the planner: both files read in parts of 1 MiB, each part through a
/// fresh read-only open by the engine's `held::look_at` (relative from the side down, no link on
/// the way or in its place, sharing everything) that is closed again before the next part. NTFS
/// refuses to rename a folder while any file below it is open, whatever its sharing, so between
/// parts nothing of the companion's is open in the side and a person renaming or moving a folder
/// meanwhile is not refused because of it. Only a regular file whose data is on this PC is read (a
/// cloud file kept online only is never read: reading it would download it). Each part's open
/// must find the very file (its identity) with the size and time it had at the first; a file
/// that is gone, another file, or one whose size or time moved is `CHANGED_WHILE_READING` for its
/// row, never an error of the whole plan.
struct HeldBytes<'a> {
    left: &'a Checked,
    right: &'a Checked,
    bounds: &'a Bounds,
    /// Called after each part is read (the tests rename a folder there); None in the command line.
    between: Option<&'a dyn Fn()>,
}

/// A file's size and last write time, from its handle.
fn stamp_of(f: &std::fs::File) -> std::io::Result<(u64, u64)> {
    use std::os::windows::fs::MetadataExt;
    let m = f.metadata()?;
    Ok((m.file_size(), m.last_write_time()))
}

fn changed_while_reading() -> std::io::Error {
    std::io::Error::other(CHANGED_WHILE_READING)
}

/// What a file was at its first open: its identity, size and time.
type AtFirst = (crate::held::Ident, (u64, u64));

impl HeldBytes<'_> {
    /// One part of `rel` from `at`, into `buf`, through an open that is closed on return. `first`:
    /// what the file was at the first part (None: this is it; it is filled in, after the checks a
    /// first open makes: a regular file, its data on this PC).
    fn part(&self, root: &Checked, rel: &str, at: u64, buf: &mut [u8], first: &mut Option<AtFirst>) -> std::io::Result<usize> {
        use std::io::{Seek, SeekFrom};
        use std::os::windows::fs::MetadataExt;
        let mut f = match crate::held::look_at(root.as_path(), rel) {
            Ok(f) => f,
            // Listed a moment ago (or read a part ago), not there now.
            Err(e) if e.kind() == std::io::ErrorKind::NotFound || e.raw_os_error() == Some(3) => return Err(changed_while_reading()),
            Err(e) => return Err(e),
        };
        let now = (crate::held::ident(&f)?, stamp_of(&f)?);
        match first {
            Some(was) if !(was.0.same(&now.0) && was.1 == now.1) => return Err(changed_while_reading()),
            Some(_) => {}
            None => {
                let m = f.metadata()?;
                if !m.is_file() || m.file_type().is_symlink() {
                    return Err(std::io::Error::other("not a regular file"));
                }
                if m.file_attributes() & ONLINE_ONLY != 0 {
                    return Err(std::io::Error::other("kept online only; not downloaded to compare it"));
                }
                *first = Some(now);
            }
        }
        f.seek(SeekFrom::Start(at))?;
        let n = read_full(&mut f, buf)?;
        // Written to while this part was read.
        if stamp_of(&f)? != now.1 {
            return Err(changed_while_reading());
        }
        Ok(n)
    }
}

impl Bytes for HeldBytes<'_> {
    fn same(&self, rel: &str) -> std::io::Result<bool> {
        let (mut ba, mut bb) = (vec![0u8; 1 << 20], vec![0u8; 1 << 20]);
        let (mut fa, mut fb): (Option<AtFirst>, Option<AtFirst>) = (None, None);
        let mut at = 0u64;
        loop {
            self.bounds.check(rel)?;
            let n = self.part(self.left, rel, at, &mut ba, &mut fa)?;
            let m = self.part(self.right, rel, at, &mut bb, &mut fb)?;
            if at == 0 && fa.map(|x| x.1.0) != fb.map(|x| x.1.0) {
                return Ok(false);
            }
            if n != m || ba[..n] != bb[..m] {
                return Ok(false);
            }
            if n < ba.len() {
                return Ok(true);
            }
            at += n as u64;
            if let Some(f) = self.between {
                f();
            }
        }
    }
}

/// As many bytes as fit (fewer only at the end).
fn read_full(f: &mut impl std::io::Read, buf: &mut [u8]) -> std::io::Result<usize> {
    let mut n = 0;
    while n < buf.len() {
        match f.read(&mut buf[n..])? {
            0 => break,
            k => n += k,
        }
    }
    Ok(n)
}

// ---------- the pair's own data: its state and its markers ----------

/// The pair's last-sync state, read only: through the path rule and the guard's checks on that very
/// path (a regular file, no link, not a device, at most `STATE_CAP`), then parsed from that same
/// handle, never more than the cap read, by the engine's own parser (`state::parse`: a damaged one
/// is said, never set aside). Ok(None): there is none.
fn read_state(data: &Path, s: &Services) -> Result<Option<state::Loaded>, Failure> {
    use std::io::Read;
    let path = state::path(data);
    let c = guard::check_path(&path, &s.cwd, s).map_err(|r| Failure::refused("The pair's last-sync state could not be read, so nothing was done.", r.word()).with_path(&path))?;
    let unreadable = |detail: String| Failure::new("io", "The pair's last-sync state could not be read, so nothing was done.").with_state("state_unreadable").with_detail(detail).with_path(&path);
    let f = match guard::open_input(&c) {
        Ok(f) => f,
        Err(ReadRefusal::Missing) => return Ok(None),
        Err(ReadRefusal::Io(e)) => return Err(unreadable(core::os_words(&e))),
        Err(e) => return Err(Failure::refused("The pair's last-sync state could not be read, so nothing was done.", e.word()).with_path(&path)),
    };
    let len = f.metadata().map_err(|e| unreadable(core::os_words(&e)))?.len();
    if len > STATE_CAP {
        return Err(Failure::refused("The pair's last-sync state is larger than VibeSync's command line reads, so nothing was done.", "too_big").with_path(&path));
    }
    // From the guard's own handle, capped: a file grown since reads as cut short (damaged).
    Ok(Some(state::parse(&mut std::io::BufReader::with_capacity(1 << 16, f.take(STATE_CAP)))))
}

/// A side's marker, as read.
#[derive(Debug)]
enum Marker {
    Missing,
    Damaged,
    /// `.vibesync` or the marker itself is a link: never followed, never read.
    Link,
    Is(pair::Marker),
}

/// The pair's marker in a side (`.vibesync\pair-<id>.json`), read through the engine's read-only
/// folders (`held::look_in`, `Seen::read_small`): a link at `.vibesync` or in the marker's place is
/// never followed (`Link`), at most a marker's size (larger: damaged). Err: it is there but could
/// not be read right now (unknown, never taken for missing, as the window takes it).
fn read_marker(root: &Checked, id: &str) -> std::io::Result<Marker> {
    let name = pair::marker_path(Path::new(""), id).file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let store = match crate::held::look_in(root.as_path(), plan::STORE_DIR) {
        Ok(s) => s,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound || e.raw_os_error() == Some(267) || e.raw_os_error() == Some(3) => return Ok(Marker::Missing),
        Err(e) if crate::held::refused(&e) => return Ok(Marker::Link),
        Err(e) => return Err(e),
    };
    match store.read_small(&name, pair::SMALL_MAX) {
        Ok((b, _)) => Ok(serde_json::from_slice::<pair::Marker>(&b).map_or(Marker::Damaged, Marker::Is)),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Marker::Missing),
        Err(e) if e.kind() == std::io::ErrorKind::InvalidData => Ok(Marker::Damaged),
        Err(e) if crate::held::refused(&e) => Ok(Marker::Link),
        Err(e) => Err(e),
    }
}

/// What a marker says of a side against the generation of the pair's usable state (one of these
/// two folders; None: no such state, so no marker can match: `no_state`). `pair::marker_matches`'s
/// rule: `ours` is exactly its true.
fn marker_word(m: &Marker, id: &str, side: Side, generation: Option<u64>) -> &'static str {
    match m {
        Marker::Missing => "missing",
        Marker::Damaged => "damaged",
        Marker::Link => "link",
        Marker::Is(m) if m.pair != id => "other_pair",
        Marker::Is(m) if m.side != side_word(side) => "other_side",
        Marker::Is(_) if generation.is_none() => "no_state",
        Marker::Is(m) if generation.is_some_and(|g| g != 0 && m.generation == g) => "ours",
        Marker::Is(_) => "older",
    }
}

// ---------- plan ----------

/// The engine's note on a row left alone, as a code (the planner's own fixed words; a test holds
/// every one of them to its code).
fn left_alone_code(plan: &Plan, i: usize) -> Option<&'static str> {
    let r = &plan.rows[i];
    if r.shape != Shape::Special {
        return None;
    }
    let kinds = [r.l.map(|e| e.kind), r.r.map(|e| e.kind)];
    for (k, code) in [(Kind::Link, "link"), (Kind::Placeholder, "online_only"), (Kind::BadName, "bad_name")] {
        if kinds.contains(&Some(k)) {
            return Some(code);
        }
    }
    let note = plan.notes.get(&(i as u32)).map(String::as_str).unwrap_or("");
    Some(if note.starts_with("Two names in this folder differ only in letter case") {
        "case_twins"
    } else if note.starts_with("Could not compare the contents") && note.contains(CHANGED_WHILE_READING) {
        "changed_while_reading"
    } else if note.starts_with("Could not compare the contents") {
        "not_compared"
    } else {
        "unreadable"
    })
}

/// A row that loses data a person may want: it removes, or replaces a newer file with an older one,
/// or replaces a file by a folder or back (a clash). Each goes to old versions first, but these are
/// the rows a person must see.
fn destructive(plan: &Plan, i: usize) -> bool {
    let r = &plan.rows[i];
    match r.effective {
        Action::RemoveLeft | Action::RemoveRight => r.shape != Shape::MovedAway,
        Action::CopyRight | Action::CopyLeft => {
            let to = if r.effective == Action::CopyRight { Side::Right } else { Side::Left };
            if r.shape == Shape::Clash {
                return true;
            }
            matches!((r.ent(to), r.ent(to.other())), (Some(t), Some(f)) if t.kind == Kind::File && f.kind == Kind::File && t.mtime > f.mtime + plan::TIME_TOLERANCE)
        }
        _ => false,
    }
}

/// One side of a row.
fn ent_json(e: Option<plan::Ent>) -> J {
    match e {
        None => J::Null,
        // A folder's or a link's size is no size of anything: null.
        Some(e) => obj! { "kind" => kind_word(e.kind), "size" => (!matches!(e.kind, Kind::Dir | Kind::Link)).then_some(e.size), "modified" => when_ticks(e.mtime) },
    }
}

/// A row for `items`; `rule`: `--conflicts`, said on a conflict's row (taken where the row can
/// take it).
fn row_json(plan: &Plan, i: usize, rule: Option<ConflictRule>) -> J {
    let r = &plan.rows[i];
    let path = plan.rel(i);
    let lossy = [r.l, r.r].iter().flatten().any(|e| e.kind == Kind::BadName);
    let mut o = obj! { "path" => path };
    if lossy {
        o.set("lossy", true);
    }
    o.set("folder", r.dir);
    o.set("action", action_word(r.effective));
    o.set("proposed", action_word(r.proposed));
    o.set("chosen", r.chosen.is_some());
    o.set("why", why_word(r.why));
    o.set("conflict", r.conflict);
    o.set("destructive", destructive(plan, i));
    if r.shape == Shape::Move
        && let Some(&src) = plan.partner.get(&(i as u32))
    {
        o.set("from", plan.rel(src as usize));
    }
    o.set("left", ent_json(r.l));
    o.set("right", ent_json(r.r));
    o.set("left_alone", left_alone_code(plan, i));
    o.set("note", plan.notes.get(&(i as u32)).cloned());
    if let Some(c) = rule.filter(|_| r.conflict) {
        o.set("conflict_rule", if plan.legal(i).contains(&c.action()) { "taken" } else { "not_taken" });
    }
    o
}

/// The safety stop's verdict as JSON.
fn hold_json(h: Option<plan::Hold>) -> J {
    match h {
        None => J::Null,
        Some(h) => {
            let side = |x: Option<(u64, u64)>| x.map_or(J::Null, |(removed, replaced)| obj! { "removed" => removed, "replaced" => replaced });
            obj! { "left" => side(h.left), "right" => side(h.right) }
        }
    }
}

/// The compare's notes, as the window says them, with a code: (code, side, the window's words).
type Note = (&'static str, Option<Side>, String);

/// What the compare found before the planner ran (the window's `run::compare`, its decisions word
/// for word): the state the plan is made against (two-way, matched to both sides by their
/// markers), the notes, each side's marker, and whether the pair has been synced before with these
/// two folders.
struct Before {
    state: Option<State>,
    notes: Vec<Note>,
    markers: [&'static str; 2],
    synced_before: bool,
}

/// The state and the markers, as the window's compare takes them (`run::compare`): two-way, a state
/// that cannot be read stops the compare; a damaged one is a note (left where it is); a state of
/// other folders, or a side whose marker is not this sync's, makes a first sync (a note). One way,
/// the state is only looked at for the markers' words and `synced_before`.
fn before(p: &Pair, mode: Mode, left: &SideAt, right: &SideAt, s: &Services) -> Result<Before, Failure> {
    let data = pair::pair_dir(&s.paths.local_data, &p.id);
    let two = mode == Mode::TwoWay;
    let loaded = match read_state(&data, s) {
        Ok(l) => l,
        Err(f) if two => return Err(f),
        Err(_) => None,
    };
    let mut notes: Vec<Note> = Vec::new();
    let st = match loaded {
        Some(state::Loaded::Some(st)) => Some(st),
        Some(state::Loaded::Damaged(msg)) => {
            if two {
                notes.push(("state_damaged", None, msg));
            }
            None
        }
        _ => None,
    };
    let of_these = st.as_ref().is_some_and(|x| x.is_of(&p.id, &p.left, &p.right));
    // Only a state of these two folders is one a marker can match.
    let generation = st.as_ref().filter(|_| of_these).map(|x| x.generation);
    let mut markers = ["unknown"; 2];
    let mut matches = [true, true];
    for (k, at) in [left, right].into_iter().enumerate() {
        let w = side_word(at.side);
        // One way, the left (the source) carries no marker: a sync never writes it.
        if !two && at.side == Side::Left {
            markers[k] = "not_used";
            continue;
        }
        match read_marker(&at.checked, &p.id) {
            Ok(Marker::Link) if two && of_these => {
                return Err(side_failure(Failure::refused(format!("The {w} folder's VibeSync folder or marker is a link, which VibeSync's command line does not follow, so nothing was done."), "marker_link"), at));
            }
            Ok(m) => {
                markers[k] = marker_word(&m, &p.id, at.side, generation);
                matches[k] = markers[k] == "ours";
            }
            Err(e) if two && of_these => {
                return Err(side_failure(Failure::new("io", format!("The {w} folder's VibeSync marker could not be read, so nothing was done.")).with_state("marker_unreadable").with_detail(core::os_words(&e)), at));
            }
            Err(_) => {}
        }
    }
    let synced_before = st.as_ref().is_some_and(|x| of_these && x.generation != 0);
    let mut state = None;
    if two && let Some(st) = st {
        if !of_these {
            notes.push(("folders_changed", None, "The pair's folders changed since its last sync, so this is compared as a first sync: nothing is removed.".into()));
        } else if let Some(side) = [Side::Left, Side::Right].into_iter().zip(matches).find(|(_, m)| !m).map(|(sd, _)| sd) {
            let w = side_word(side);
            notes.push((
                "not_as_last_synced",
                Some(side),
                format!("The {w} folder is not as this pair last synced it (its VibeSync marker is missing or from another sync: another drive, an older copy, a restore), so this is compared as a first sync: nothing is removed."),
            ));
        } else {
            state = Some(st);
        }
    }
    Ok(Before { state, notes, markers, synced_before })
}

/// A late usage error (a `--set` that matches no row, or an action the row cannot take): exit 2,
/// no result, no `--out`.
fn late_usage(sentence: &str, value: &str, detail: Option<String>) -> Outcome<J> {
    let mut u = core::usage(&APP, Some("plan"), sentence, Some(OsStr::new(value)));
    if let Some(d) = detail {
        u = u.with_detail(d);
    }
    Outcome::fail(Failure::from(u))
}

fn plan_cmd(q: &PlanLine, s: &Services, call: &Call) -> Outcome<J> {
    let started = Instant::now();
    let pairs = match saved_pairs(s) {
        Ok(v) => v,
        Err(f) => return Outcome::fail(f),
    };
    let p = match pick(&pairs, &q.pair) {
        Ok(p) => p.clone(),
        Err(f) => return Outcome::fail(f),
    };
    let places = saved_places(&pairs, s);
    // Both texts first, then each side looked at: nothing is opened for a pair one of whose paths
    // the path rule refuses.
    let (left, right) = match (side_text(&p, Side::Left, &places, s), side_text(&p, Side::Right, &places, s)) {
        (Ok(l), Ok(r)) => (l, r),
        (Err(f), _) | (_, Err(f)) => return Outcome::fail(f),
    };
    for at in [&left, &right] {
        if let Err(f) = side_open(at, &places, s) {
            return Outcome::fail(f);
        }
    }
    let data = pair::pair_dir(&s.paths.local_data, &p.id);
    if busy(&data, s) {
        return Outcome::fail(Failure::new("busy", "This pair is being synced in a VibeSync window right now, so nothing was compared.").with_state("syncing"));
    }
    // The window's own check before every compare: two paths to one folder, or one inside the other
    // by a link or another path to it.
    let pr = pair::probe(left.checked.as_path(), right.checked.as_path());
    if pr.one_folder {
        return Outcome::fail(Failure::refused("The pair's two folders are one folder (one path leads to the other), so nothing was compared.", "same_folder"));
    }
    if let Some(inner) = pr.nested {
        return Outcome::fail(Failure::refused("One of the pair's folders is inside the other, so nothing was compared.", "nested").with_items(vec![J::from(side_word(inner))]));
    }
    let mode = q.mode.unwrap_or(p.mode);
    let compare = q.compare.unwrap_or(p.compare);
    let b = match before(&p, mode, &left, &right, s) {
        Ok(b) => b,
        Err(f) => return Outcome::fail(f),
    };
    let bounds = Bounds::new(q.max, s);
    let ex = Exclusions::new(&p.exclusions);
    let opt = Options { mode, compare, exclusions: &ex };
    let (lt, rt) = (HeldTree { root: &left.checked, bounds: &bounds, online: Default::default() }, HeldTree { root: &right.checked, bounds: &bounds, online: Default::default() });
    let bytes = HeldBytes { left: &left.checked, right: &right.checked, bounds: &bounds, between: None };
    let mut plan = plan::plan(&lt, &rt, b.state, &opt, &bytes);
    let pair_json = obj! { "id" => p.id.clone(), "name" => p.name.clone() };
    let name = core::clean_name(&p.name, NAME_SHOWN);
    if let Some(cut) = bounds.cut() {
        let why = match cut {
            Cut::Time => "it took longer than --max",
            Cut::Count => "the two folders hold more than 2 000 000 entries",
            Cut::Depth => "a folder lies more than 256 levels deep",
        };
        let summary = format!("The preview of {name} stopped before it was done ({why}) after {} entries were listed; nothing was planned.", crate::format::count(bounds.listed()));
        let r = J::result(summary, vec![("pair", pair_json), ("listed", J::from(bounds.listed())), ("elapsed_ms", J::from(started.elapsed().as_millis() as u64)), ("ready", J::from(false))]);
        return Outcome { result: Some(r), error: Some(Failure::new("partial", "The preview stopped before it was done, so nothing was planned.").with_state(cut.state())) };
    }
    if let Some(e) = &plan.root_error {
        return Outcome::fail(Failure::new("io", "One of the pair's folders could not be read, so nothing was compared.").with_state("side_unreadable").with_detail(e.clone()));
    }
    // A side with no file at all (online-only ones count as files here) while the other has some,
    // after a sync of these two folders left files in both, and a plan AS FIRST PROPOSED that would
    // remove on the other side because of it: an unplugged drive whose letter now leads elsewhere,
    // a share not mounted, a wiped folder whose marker stayed. Never planned as "everything was
    // deleted there". An empty side the plan only copies into (a new stick, a mirror's empty
    // target, a first sync) is planned as the window plans it.
    let proposed = plan.totals();
    if b.synced_before {
        let (lp, rp) = (plan.left_files + lt.online.get(), plan.right_files + rt.online.get());
        for (side, mine, other, removes) in [(Side::Left, lp, rp, proposed.remove_right), (Side::Right, rp, lp, proposed.remove_left)] {
            if mine == 0 && other > 0 && removes > 0 {
                let at = if side == Side::Left { &left } else { &right };
                return Outcome::fail(side_failure(Failure::new("changed", format!("The {} folder holds no file at all, although this pair's last sync left files in it; it may be another drive or a share that is not connected, so nothing was planned.", side_word(side))).with_state("side_empty"), at));
            }
        }
    }
    // The safety stop, on the plan as first proposed (F7): the caller's choices cannot get under it.
    let hold = plan.check();
    let mut rule = None;
    let (mut taken, mut not_taken) = (0u64, 0u64);
    if let Some(c) = q.conflicts {
        let a = c.action();
        for i in 0..plan.rows.len() {
            if !plan.rows[i].conflict || !plan.shown(i) {
                continue;
            }
            if plan.legal(i).contains(&a) {
                let r = &mut plan.rows[i];
                r.chosen = (a != r.proposed).then_some(a);
                taken += 1;
            } else {
                not_taken += 1;
            }
        }
        plan.refresh();
        rule = Some(c);
    }
    if !q.sets.is_empty() {
        let mut at: std::collections::HashMap<String, Vec<usize>> = std::collections::HashMap::new();
        for i in 0..plan.rows.len() {
            if plan.shown(i) {
                at.entry(plan.rel(i)).or_default().push(i);
            }
        }
        for (path, a) in &q.sets {
            let given = format!("{path}={}", action_word(*a));
            let i = match at.get(path).map(Vec::as_slice) {
                Some([one]) => *one,
                Some(_) => return late_usage("--set names a path that two rows of this plan have; it cannot tell them apart.", &given, None),
                None => return late_usage("--set names a path that is no row of this plan.", &given, None),
            };
            if !plan.set(i, *a) {
                let legal: Vec<&str> = plan.legal(i).into_iter().map(action_word).collect();
                let detail = if legal.is_empty() { "this row takes no action of its own".to_string() } else { format!("this row takes {}", legal.join(", ")) };
                return late_usage("--set gives a row an action it cannot take.", &given, Some(detail));
            }
        }
    }
    let chosen_any = q.conflicts.is_some() || !q.sets.is_empty();
    let hold_chosen = if chosen_any { plan.check() } else { None };
    let mut not_ready: Vec<J> = Vec::new();
    if !plan.has_work() {
        not_ready.push(J::from("nothing_to_do"));
    }
    if hold.is_some() || hold_chosen.is_some() {
        not_ready.push(J::from("safety_stop"));
    }
    if mode != p.mode {
        not_ready.push(J::from("mode_not_saved"));
    }
    let ready = not_ready.is_empty();
    let t = plan.totals();
    // The rows: destructive ones first, then the rest, each in tree order.
    let mut first = Vec::new();
    let mut rest = Vec::new();
    for i in 0..plan.rows.len() {
        let r = &plan.rows[i];
        if !plan.shown(i) || (!q.all && r.effective == Action::Same && r.case_fix.is_none()) {
            continue;
        }
        let row = row_json(&plan, i, rule);
        if destructive(&plan, i) { first.push(row) } else { rest.push(row) }
    }
    let destructive_total = first.len() as u64;
    let limit = call.parsed().number("--limit").unwrap_or(1000) as usize;
    let destructive_cut = destructive_total.saturating_sub(limit as u64);
    let items: Vec<J> = first.into_iter().chain(rest).collect();
    let sides = |at: &SideAt, k: usize, files: u64, bytes: u64| {
        let (serial, label, fs, free) = volume_of(&at.checked);
        // The path that was checked and opened, as a person writes it.
        let (path, lossy) = core::lossy_os(at.checked.shown().as_os_str());
        let mut o = obj! { "path" => path };
        if lossy {
            o.set("lossy", true);
        }
        o.set("volume_serial", serial);
        o.set("volume_label", label);
        o.set("file_system", fs);
        o.set("free_bytes", free);
        o.set("marker", b.markers[k]);
        o.set("files", files);
        o.set("bytes", bytes);
        o
    };
    let first_sync = mode == Mode::TwoWay && !plan.stateful;
    let summary = plan_summary(&name, mode, p.mode, compare, &t, first_sync, hold.or(hold_chosen), ready, plan.has_work(), destructive_cut);
    let notes: Vec<J> = b.notes.iter().map(|(code, side, text)| obj! { "code" => *code, "side" => side.map(side_word), "text" => text.clone() }).collect();
    let mut r = J::result(
        summary,
        vec![
            ("pair", pair_json),
            ("mode", J::from(mode_word(mode))),
            ("mode_saved", J::from(mode_word(p.mode))),
            ("compare", J::from(compare_word(compare))),
            ("compare_saved", J::from(compare_word(p.compare))),
            ("first_sync", J::from(first_sync)),
            ("notes", J::Arr(notes)),
            ("sides", obj! { "left" => sides(&left, 0, plan.left_files, plan.left_bytes), "right" => sides(&right, 1, plan.right_files, plan.right_bytes) }),
            (
                "totals",
                obj! {
                    "to_right" => t.to_right, "to_right_bytes" => t.to_right_bytes, "to_left" => t.to_left, "to_left_bytes" => t.to_left_bytes,
                    "remove_left" => t.remove_left, "remove_right" => t.remove_right, "replace_left" => t.replace_left, "replace_right" => t.replace_right,
                    "moves" => t.moves, "keep_both" => t.keep_both, "conflicts" => t.conflicts, "same" => t.same, "skipped" => t.skipped,
                },
            ),
            ("hold", hold_json(hold)),
            ("hold_chosen", hold_json(hold_chosen)),
            ("ready", J::from(ready)),
            ("not_ready", J::Arr(not_ready)),
            ("choices", obj! { "conflicts" => rule.map(ConflictRule::word), "conflicts_taken" => taken, "conflicts_not_taken" => not_taken, "set" => q.sets.len() }),
        ],
    );
    core::put_list(&mut r, call.parsed(), "items", items);
    r.set("destructive_total", destructive_total);
    r.set("destructive_cut", destructive_cut);
    Outcome::ok(r)
}

/// The plan in words: counts, sizes and the pair's (cleaned) name only.
#[allow(clippy::too_many_arguments)]
fn plan_summary(name: &str, mode: Mode, saved: Mode, compare: Compare, t: &plan::Totals, first_sync: bool, hold: Option<plan::Hold>, ready: bool, work: bool, destructive_cut: u64) -> String {
    use crate::format::{bytes, count};
    let by = if compare == Compare::Content { "by content" } else { "by time" };
    let mut s = format!("{name} ({}, {by}): ", mode_word(mode));
    // Every phrase from the totals after the choices: "the same" only when nothing is skipped, in
    // conflict or left alone either.
    let conflicts = if t.conflicts == 1 { "1 conflict left as it is".to_string() } else { format!("{} conflicts left as they are", count(t.conflicts)) };
    let skipped = format!("{} skipped or left alone", count(t.skipped));
    if !work && t.conflicts == 0 && t.skipped == 0 {
        s.push_str("nothing to do, both folders are the same.");
    } else if !work {
        let parts: Vec<String> = [(t.conflicts > 0).then(|| conflicts.clone()), (t.skipped > 0).then(|| skipped.clone())].into_iter().flatten().collect();
        s.push_str(&format!("nothing to do: {}.", parts.join(", ")));
    } else {
        let mut parts = Vec::new();
        if t.to_right > 0 {
            parts.push(format!("{} to copy right ({})", count(t.to_right), bytes(t.to_right_bytes)));
        }
        if t.to_left > 0 {
            parts.push(format!("{} to copy left ({})", count(t.to_left), bytes(t.to_left_bytes)));
        }
        if t.replace_right + t.replace_left > 0 {
            parts.push(format!("{} of them replacing a file", count(t.replace_right + t.replace_left)));
        }
        if t.remove_right > 0 {
            parts.push(format!("{} to remove on the right", count(t.remove_right)));
        }
        if t.remove_left > 0 {
            parts.push(format!("{} to remove on the left", count(t.remove_left)));
        }
        if t.moves > 0 {
            parts.push(format!("{} to move or rename", count(t.moves)));
        }
        if parts.is_empty() {
            parts.push("only folders to make or remove".to_string());
        }
        if t.conflicts > 0 {
            parts.push(conflicts);
        }
        if t.skipped > 0 {
            parts.push(skipped);
        }
        s.push_str(&parts.join(", "));
        s.push('.');
    }
    if first_sync && t.remove_left + t.remove_right == 0 {
        s.push_str(" A first sync: nothing is removed.");
    } else if first_sync {
        s.push_str(" A first sync: the planner proposes no removal; the removals above were chosen.");
    }
    if let Some(h) = hold {
        let side = |x: Option<(u64, u64)>, w: &str| x.map(|(rm, rp)| format!("{} removed and {} replaced on the {w}", count(rm), count(rp)));
        let both: Vec<String> = [side(h.left, "left"), side(h.right, "right")].into_iter().flatten().collect();
        s.push_str(&format!(" The safety stop holds it ({}); its yes is the person's, in the window.", both.join(", ")));
    }
    if mode != saved {
        s.push_str(&format!(" A preview only: the pair syncs {}.", mode_word(saved)));
    }
    if destructive_cut > 0 {
        s.push_str(&format!(" {} rows that remove or replace are past --limit and not listed.", count(destructive_cut)));
    }
    if ready {
        s.push_str(" A Sync in the window would start without asking.");
    }
    s
}

// ---------- versions ----------

/// One old-versions folder of the pair's.
struct Kept {
    side: Side,
    stamp: String,
    folder: PathBuf,
    files: u64,
    bytes: u64,
    online: u64,
    links: u64,
}

fn versions_cmd(q: &VersionsLine, s: &Services, call: &Call) -> Outcome<J> {
    let pairs = match saved_pairs(s) {
        Ok(v) => v,
        Err(f) => return Outcome::fail(f),
    };
    let p = match pick(&pairs, &q.pair) {
        Ok(p) => p.clone(),
        Err(f) => return Outcome::fail(f),
    };
    let places = saved_places(&pairs, s);
    let bounds = Bounds::new(q.max, s);
    let mut kept: Vec<Kept> = Vec::new();
    let mut found: Vec<(Side, String, Item, String)> = Vec::new();
    let mut side_rows: Vec<J> = Vec::new();
    // Both texts first: nothing of either side is opened when the path rule refuses one.
    let texts = [side_text(&p, Side::Left, &places, s), side_text(&p, Side::Right, &places, s)];
    for (side, t) in [Side::Left, Side::Right].into_iter().zip(&texts) {
        let saved = p.root(side);
        let (path, _) = core::lossy_os(saved.as_os_str());
        let store = match t {
            Err(f) => f.state.unwrap_or("unknown_folder"),
            Ok(at) => match side_open(at, &places, s) {
                Err(f) => f.state.unwrap_or("unknown_folder"),
                Ok(()) => versions_side(at, &p.id, q, &bounds, &mut kept, &mut found),
            },
        };
        side_rows.push(obj! { "path" => path, "store" => store });
    }
    kept.sort_by(|a, b| b.stamp.cmp(&a.stamp).then((a.side == Side::Right).cmp(&(b.side == Side::Right))));
    let (files, size) = (kept.iter().map(|k| k.files).sum::<u64>(), kept.iter().map(|k| k.bytes).sum::<u64>());
    let name = core::clean_name(&p.name, NAME_SHOWN);
    let on = |sd: Side| kept.iter().filter(|k| k.side == sd).count();
    let mut summary = match kept.len() {
        0 => format!("{name} keeps no old versions in either folder that could be read."),
        n => format!(
            "{name} keeps {} old-version folder{} ({} on the left, {} on the right): {}, {} in all.",
            crate::format::count(n as u64),
            if n == 1 { "" } else { "s" },
            on(Side::Left),
            on(Side::Right),
            crate::format::files(files),
            crate::format::bytes(size)
        ),
    };
    if q.find.is_some() {
        summary.push_str(&format!(" {} kept aside {} the text.", crate::format::files(found.len() as u64), if found.len() == 1 { "matches" } else { "match" }));
    }
    let cut = bounds.cut();
    if let Some(c) = cut {
        summary = format!("The listing stopped before it was done ({}); what was read so far: {summary}", c.state().replace('_', " "));
    }
    let rows: Vec<J> = kept
        .iter()
        .map(|k| {
            let started = crate::time::parse_run_id(&k.stamp).and_then(|l| s.zone.to_utc(l.wall()).first().copied()).and_then(core::rfc3339);
            let (folder, lossy) = core::lossy_os(k.folder.as_os_str());
            let mut o = obj! { "side" => side_word(k.side), "stamp" => k.stamp.clone(), "started" => started, "folder" => folder };
            if lossy {
                o.set("lossy", true);
            }
            o.set("files", k.files);
            o.set("bytes", k.bytes);
            o.set("online_only", k.online);
            o.set("links", k.links);
            o
        })
        .collect();
    let mut r = J::result(summary, vec![("pair", obj! { "id" => p.id.clone(), "name" => p.name.clone() }), ("sides", obj! { "left" => side_rows[0].clone(), "right" => side_rows[1].clone() })]);
    core::put_list(&mut r, call.parsed(), "versions", rows);
    if q.find.is_some() {
        found.sort_by(|a, b| b.1.cmp(&a.1).then(a.3.cmp(&b.3)));
        let files: Vec<J> = found
            .into_iter()
            .map(|(side, stamp, it, path)| {
                let mut o = obj! { "side" => side_word(side), "stamp" => stamp, "path" => path };
                if it.kind == Kind::BadName {
                    o.set("lossy", true);
                }
                o.set("size", it.size);
                o.set("modified", when_ticks(it.mtime));
                o.set("online_only", it.kind == Kind::Placeholder);
                o
            })
            .collect();
        core::put_list(&mut r, call.parsed(), "files", files);
    }
    match cut {
        Some(c) => Outcome { result: Some(r), error: Some(Failure::new("partial", "The listing stopped before it was done; what was read so far is given.").with_state(c.state())) },
        None => Outcome::ok(r),
    }
}

/// One side's old versions of the pair `id`: its `.vibesync\versions` opened read-only (a link
/// there is refused, never followed; nothing held back), each `<stamp>` folder whose `.owner` tag
/// names the pair walked the same way (`held::look_in`; links inside counted, never followed;
/// files kept online only counted, never opened). The store's word.
fn versions_side(at: &SideAt, id: &str, q: &VersionsLine, bounds: &Bounds, kept: &mut Vec<Kept>, found: &mut Vec<(Side, String, Item, String)>) -> &'static str {
    let base = format!("{}\\versions", plan::STORE_DIR);
    let v = match crate::held::look_in(at.checked.as_path(), &base) {
        Ok(v) => v,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound || e.raw_os_error() == Some(3) => return "none",
        Err(e) if e.raw_os_error() == Some(267) => return "not_a_folder",
        Err(e) if crate::held::refused(&e) => return "store_link",
        Err(_) => return "unreadable",
    };
    let Ok(list) = v.list() else { return "unreadable" };
    let _ = bounds.count(list.len());
    for e in list {
        if bounds.cut().is_some() {
            break;
        }
        if e.kind != Kind::Dir || crate::time::parse_run_id(&e.name).is_none() {
            continue;
        }
        let ours = v.read_small(&format!("{}.owner", e.name), pair::SMALL_MAX).is_ok_and(|(t, _)| String::from_utf8_lossy(&t).trim() == id);
        if !ours {
            continue;
        }
        let mut k = Kept { side: at.side, stamp: e.name.clone(), folder: at.checked.shown().join(&base).join(&e.name), files: 0, bytes: 0, online: 0, links: 0 };
        let mut stack = vec![String::new()];
        while let Some(rel) = stack.pop() {
            if bounds.check(&rel).is_err() {
                break;
            }
            let full = if rel.is_empty() { format!("{base}\\{}", e.name) } else { format!("{base}\\{}\\{rel}", e.name) };
            let Ok(items) = crate::held::look_in(at.checked.as_path(), &full).and_then(|h| h.list()) else { continue };
            if bounds.count(items.len()).is_err() {
                break;
            }
            for it in items {
                let path = plan::join(&rel, &it.name);
                match it.kind {
                    Kind::Dir => stack.push(path),
                    Kind::Link => k.links += 1,
                    Kind::File | Kind::Placeholder | Kind::BadName => {
                        k.files += 1;
                        k.bytes += it.size;
                        k.online += u64::from(it.kind == Kind::Placeholder);
                        if let Some(f) = &q.find
                            && path.to_lowercase().contains(f.as_str())
                        {
                            found.push((at.side, e.name.clone(), it, path));
                        }
                    }
                }
            }
        }
        kept.push(k);
    }
    "ok"
}
