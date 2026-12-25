//! The command line, for scripts and AI agents: `VibeSync-cli.exe <command> [arguments]` (contract
//! 2, the same in every VibeWare app), a console program beside the window's exe
//! (src/bin/vibesync-cli.rs hands over here). Exactly one JSON document on stdout and an exit code;
//! no window, dialog, tray, elevation, release-list check or settings write.
//!
//! It syncs only through `apply <plan id>`, and then by the window's own sync (`run::sync`): the
//! same steps, the same state file, markers, old versions and per-pair lock the window's Sync
//! writes, so the window carries on from a companion's sync and the reverse. `plan` saves what it
//! previewed under an id (its own plans folder, held as itself: `guard::own_folder`); `apply`
//! PLANS AGAIN, re-checks every rule `plan` judged, and syncs only when the new plan is the saved
//! one row for row (every row's path, action, reason and both sides' size, time and file id: a
//! SHA-256 over them all), else `changed` with the rows that differ. Each row is checked once more
//! right before the engine acts on it (the engine's own size/time/presence check, and here its
//! file id). Window parity (the owner's direction of 2026-11-25): the safety stop is passed only
//! by `plan --sync-anyway` (the window's Sync anyway), its numbers bound in the plan; a side on a
//! network share or a mapped drive the person saved is synced as the window syncs it (held from
//! the share's root down, `held::keep`); a side that is not the folder this pair last synced is
//! synced as the window does (two-way: a first sync that removes nothing; one way: the plan as it
//! is, with a note when it removes there). Every removed or replaced file
//! goes to the side's old versions first (the engine's `versions::set_aside_in`, a rename by held
//! handles); `versions` lists them. `add-pair`, `edit-pair` and `remove-pair` change pairs.json
//! as the window's pair dialog does (its validator `pair::check`, its change landed on the list as
//! it is on disk now, written whole by the guard's own-folder writer); prefs are never written.
//! What it reads:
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
//!   known ones, the path rule's exception for saved pairs) and then a walk from its drive down that looks at
//!   each step as itself, BEFORE anything opens it; the engine is handed exactly the path that was
//!   checked (`Checked::as_path()`). A saved path with a link on the way is never opened through
//!   (`side_link`: the window would follow it).
//! - `versions`: the old versions this pair's syncs set aside in each side's `.vibesync\versions`
//!   (each stamp folder's `.owner` tag names its pair), through the same held folders.
//!
//! What `apply` holds and writes (see "apply" below for the order): the plan's lock and mark
//! (`plans\<id>.lock`, `<id>.applied`: claimed, then started with this process as its owner on the
//! disk BEFORE the engine runs, then done; the history is these marks); each side's own folder
//! (on a share or a mapped drive: every folder from its root down, by `held::keep`, identity by
//! file id where the server gives one), walked from its drive down without following anything, then opened again as itself and held
//! with reading and writing shared but never deleting until the apply ends, and so the `.vibesync`
//! folder inside each side the sync writes (made first when it is not there: a side that holds a
//! folder cannot be made a junction in place): neither those folders nor any folder above them can
//! be renamed, moved, removed or swapped for a link meanwhile, and nothing below them is held (the
//! one place in this app where a handle is kept across an operation); before every step both
//! sides are proved to be the held folders by their saved paths (else the sync stops, no state
//! saved, `side_changed`); the pair's own data folder held as itself (`own_folder`, no link taken;
//! looked at again after the sync); and for the sync's length the window's own per-pair lock,
//! taken by the engine (`pair::try_lock`). A content plan's "differs" verdicts are read again at
//! apply; only its "the same" verdicts (rows that do nothing) are taken from the plan file.
//! Background plans and applies (`start plan`, `start apply`) go through the family's run module
//! (`cli_runs`): its detached copy of this exe is the one program the companion starts.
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
use crate::cli_guard::{self as guard, AtError, Checked, Places, Probe, ReadRefusal};
use crate::cli_runs;
use crate::exclude::{Exclusions, fold};
use crate::pair::{self, Pair};
use crate::plan::{self, Action, Bytes, Compare, Ent, Item, Kind, Mode, Options, Plan, Shape, Side, Tree, Why};
use crate::run::{self, Control, Done, Outcomes};
use crate::state::{self, State};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::ffi::{OsStr, OsString};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// A panic's one sentence (`internal`): nothing of the panic's own text, which may hold anything.
pub const INTERNAL: &str = "Something went wrong inside VibeSync; this is a bug.";
/// The most of pairs.json read (a pair is well under 1 KB).
const PAIRS_CAP: u64 = 4 << 20;
/// The most of a pair's last.json read (the window's is a few hundred bytes).
const LAST_CAP: u64 = 64 << 10;
/// The most of a pair's last-sync state read (100 000 records are about 10 MB).
pub const STATE_CAP: u64 = 256 << 20;
/// Entries listed in one call, both sides together, at most by default (`--entries` changes it):
/// past it the answer is `partial`.
pub const ENTRIES_CAP: u64 = 2_000_000;
/// `--entries` at most: a finite bound on what one plan holds in memory.
pub const ENTRIES_MAX: u64 = 20_000_000;
/// Folder levels below a side listed at most: deeper is `partial` (`too_deep`).
pub const DEPTH_CAP: usize = 256;
/// `--max`'s default (every job has an end).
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
/// The background copy's internal command (`cli_runs`).
pub const CHILD: &str = "_detached";
/// How long a plan may be applied, and how long plans and their marks (the history) are kept.
const PLAN_DAYS: u64 = 30;
/// The most of a plan file read (its rows to do and a content compare's verdicts: room for
/// `VERDICTS_CAP` of them).
const PLAN_CAP: u64 = 768 << 20;
/// The most of a plan's mark (an apply's record) read.
const MARK_CAP: u64 = 1 << 20;
/// Rows that change something, kept in a plan file for apply's list of rows that differ: past it
/// the plan is still bound whole by its digest, and only these are listed.
const WORK_SAVED: usize = 20_000;
/// A content compare's verdicts kept in a plan at most: past it the plan is not ready (too_big).
const VERDICTS_CAP: usize = 2_000_000;
/// Rows that differ listed by apply's `changed`, at most.
const DIFF_LISTED: usize = 50;
/// A failed or left row kept in an apply's record, at most.
const RECORD_ROWS: usize = 200;
/// `--max` of a foreground plan or apply, at most (longer: `start plan`, `start apply`).
const FOREGROUND_MAX: Duration = Duration::from_secs(600);
/// A background run's file, read at most (a plan's keeps up to `RUN_ROWS` rows).
const RUN_FILE_CAP: u64 = 16 << 20;
/// Rows a background plan keeps in its run file, at most (its `--limit`, up to this).
const RUN_ROWS: usize = 10_000;
/// A path in a background plan's run file, at most (characters: the longest path Windows takes).
const RUN_PATH_CAP: usize = 32_767;
/// The current file in a run file, at most (characters).
const CURRENT_CAP: usize = 1024;
/// How often a background apply rewrites its run file while the sync runs.
const RUN_SAVE_MS: u64 = 1000;
/// How often an apply looks at its deadline and a stop request.
const LOOK_MS: u64 = 100;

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
const MARKER_VALUES: &[&str] = &["ours", "interrupted", "older", "no_state", "not_used", "other_side", "other_pair", "damaged", "link", "missing", "unknown"];
const NOT_READY_VALUES: &[&str] = &["nothing_to_do", "safety_stop", "side_emptied", "mode_not_saved", "no_space", "too_big", "versions_blocked"];
const ON_OFF: &[&str] = &["on", "off"];
const KEEP_WORDS: &[&str] = &["7", "30", "90", "0"];
const ROW_RESULT_VALUES: &[&str] = &["failed", "changed", "left_alone", "not_reached"];
const MARK_VALUES: &[&str] = &["claimed", "started", "done", "refused", "interrupted"];
const PHASE_VALUES: &[&str] = &["planning", "starting", "syncing", "removing", "tidying", "ended"];
const RUN_STATE_VALUES: &[&str] = &["waiting", "running", "done", "stopped", "failed"];
const BEGAN_VALUES: &[&str] = &["yes", "no", "unknown"];
const NOTE_VALUES: &[&str] = &["state_damaged", "folders_changed", "not_as_last_synced", "side_emptied", "side_empty", "marker_missing_one_way", "from_another_pc"];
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
    "The longest the command may take, 1s to 10m: when it is not done by then it stops and answers partial (state time_limit) with what was read so far.",
);

const PLAN_ID_ARG: Arg = Arg {
    name: "plan",
    ty: Type::Text("plan id"),
    required: true,
    many: false,
    meaning: "The id a ready plan printed (plan_id, like 001795410101797-63196): never a pair, a path or anything else.",
};

const PAIRS: Cmd = Cmd {
    name: "pairs",
    purpose: "The pairs saved in the VibeSync window: each one's two folders as saved (a portable copy's on its own drive under that drive's letter now), how it syncs, what it leaves out, its last sync's result and whether it is syncing right now. Neither folder of any pair is opened.",
    options: &[core::limit(1, 1000, 100, "How many pairs are listed.")],
    examples: &["pairs", "pairs --limit 10 --out pairs.json"],
    result: "summary (counts only, never a name or a path), settings (pairs.json read, missing, damaged or unreadable: missing, damaged and unreadable all list no pair), pairs [ { id, name, usable (false: the window gives it an id of its own when it next saves it; plan and versions do not take it), unusable (unusable_values, null when usable), left { path (as saved; on a portable copy's own drive, under its letter now), share (a \\\\server\\share path), path_state (path_state_values: ok, or the path rule's word for a saved path that is never opened) }, right { the same }, mode (mode_values), compare (compare_values), exclusions [ the names and patterns left out, as saved ], keep_days (how long old versions are kept, 0: always), compare_on_open, busy (a sync of this pair is under way in a VibeSync window right now; a lock file a power cut left behind reads as one until the window compares or syncs that pair once), last { when, outcome (outcome_values), line (the window's own result line) } (null when there is none), last_state (last_state_values) } ], pairs_total, more.",
    values: &[("settings", SETTINGS_VALUES), ("unusable", UNUSABLE_VALUES), ("path_state", PATH_STATE_VALUES), ("mode", MODE_WORDS), ("compare", COMPARE_WORDS), ("outcome", OUTCOME_VALUES), ("last_state", LAST_STATE_VALUES)],
    ..Cmd::EMPTY
};

/// `plan`'s and `start plan`'s `--max` (a foreground plan takes at most 10 minutes: `prepare`).
const PLAN_MAX: Opt = Opt::value(
    "--max",
    Type::Duration { min_ms: 1000, max_ms: core::DAY_MS },
    Def::Text("110s"),
    "The longest the command may take, 1s to 10m, up to 24h with start plan (a content compare of a big pair): when it is not done by then it stops and answers partial (state time_limit), nothing planned.",
);

const PLAN: Cmd = Cmd {
    name: "plan",
    purpose: "The preview: what a Sync of a saved pair would do now, file by file, on each side (copy, replace, move, remove into old versions, keep both), with its conflicts and the safety stop's verdict. It changes nothing in either folder: the window's Compare, made by the same planner, without ever following a link. A ready plan is saved under plan_id for apply.",
    args: &[PAIR_ARG],
    options: &[
        Opt::value("--mode", Type::Words(MODE_WORDS), Def::None, "Preview as if the pair synced this way (nothing is saved: the pair keeps its own). A plan in a mode the pair does not have is never ready (not_ready mode_not_saved): edit-pair --mode saves the pair's mode, as the window's header does."),
        Opt::value("--compare", Type::Words(COMPARE_WORDS), Def::None, "Compare by size and modified time (time) or by the bytes themselves (content: both files read whole, which takes as long as reading them). Nothing is saved: the pair keeps its own."),
        Opt::value("--conflicts", Type::Words(CONFLICT_WORDS), Def::None, "What every conflict gets, where the row can take it: skip (as proposed), keep-left (the left's goes right), keep-right (the right's goes left), keep-both (the older one renamed name (conflict YYYY-MM-DD).ext, both kept). A conflict that cannot take it (a deletion against a change) stays skipped, said per row (conflict_rule not_taken). --set wins over it."),
        Opt { name: "--set", kind: core::Kind::Repeat(1000), ty: Type::Text("path=action"), default: Def::None, meaning: "A row's action, as the window's row menu sets it: the row's path relative to the pair (as items gives it, \\ between names; never a full path, never . or ..; a leading .\\ is dropped, for a name that starts with -), =, and one of copy_right, copy_left, remove_left, remove_right, move_right, move_left, keep_both or skip. A folder's action goes to everything inside it that can take it. The path must be a row of this plan; the action one the row can take (else a usage error, the ones it can take in detail). Split at the last =. Repeats, up to 1000 times." },
        Opt::flag("--sync-anyway", "Pass the safety stop, as the window's Sync anyway does after the person has looked: the plan is ready although it holds, and the numbers it holds at (removed and replaced on each side) are bound in the plan; apply refuses (safety_stop) if the plan made again holds at more on either side. Without it a plan the safety stop holds is never ready. It also answers the window's other question, a side that holds no file VibeSync would sync although the pair synced before (not_ready side_emptied): the plan then copies everything back into that side, as the window does after its Sync anyway. It passes side_empty too (a side that holds no file at all although the pair's last sync left files in it, while the plan would remove files on the other side): the plan then removes those files from the other side, as the window's Sync anyway does, and they go to old versions; the safety stop's numbers are bound in the plan as always."),
        Opt::value("--entries", Type::Number { min: 1000, max: ENTRIES_MAX }, Def::Num(ENTRIES_CAP), "The most entries both folders together may hold before the preview stops (partial, too_many), up to 20 000 000: a bound on the memory one plan takes. apply plans again with the same bound. The pair's last-sync state is read up to as many records (2 000 000 at least), some 200 bytes of memory each."),
        Opt::flag("--all", "List the rows that are the same on both sides too (the window's \"Same\" filter)."),
        core::limit(1, 10_000, 1000, "How many rows are listed. Rows that remove or replace a newer file with an older one come first, and when the limit cuts some of them the result says how many."),
        PLAN_MAX,
    ],
    examples: &["plan Photos", "plan Photos --mode mirror", "plan Work --conflicts keep-left --set \"Finance\\budget.xlsx=copy_right\"", "plan Photos --sync-anyway", "plan 3fa0b6c2d4e1 --compare content --max 5m --out plan.json"],
    result: "summary (counts, sizes and the pair's name only, never a file name), plan_id (the id apply takes; null when the plan is not ready: nothing is saved then), expires (when apply stops taking it, 30 days on; null with no plan_id), pair { id, name }, mode (mode_values; as given with --mode, else the pair's), mode_saved (the pair's own), compare (compare_values), compare_saved, first_sync (two-way only: no usable last-sync state, so nothing is removed unless chosen), notes [ { code (note_values), side (left or right, for not_as_last_synced, side_emptied, side_empty (with --sync-anyway: that side is empty and what the plan removes on the other side goes to old versions) and marker_missing_one_way), text (the window's own words; marker_missing_one_way's are VibeSync-cli.exe's, counts only); from_another_pc: a one-way pair a portable copy saved on another PC, whose folders may be other folders on this one, so read the plan before apply, which syncs it all the same and makes the pair this PC's } ], sides { left { path (as checked and opened: the saved path made absolute), volume_serial, volume_label, file_system, free_bytes, marker (marker_values: this pair's VibeSync marker in the side: ours as the last sync left it, interrupted when a sync of this pair began and did not finish (the next sync is a first sync: nothing removed), older from another sync, no_state when the pair has no usable last-sync state to match it to, not_used for a one-way pair's left side, which carries none), files, bytes }, right { the same } }, totals { to_right, to_right_bytes, to_left, to_left_bytes, remove_left, remove_right, replace_left, replace_right, moves, keep_both, conflicts, same, skipped } (with the choices made), hold { left { removed, replaced } | null, right { ... } | null } (the safety stop, judged on the plan as first proposed, before --set and --conflicts; null when it does not hold), hold_chosen (the same with the choices made; null without choices or when it does not hold), sync_anyway (--sync-anyway given: a hold does not keep the plan from being ready), ready (true when apply would carry it out: something to do, no hold and no emptied side unless --sync-anyway, the pair's own mode, room on each side), not_ready [ not_ready_values: safety_stop (the safety stop holds and --sync-anyway was not given), side_emptied (a side holds no file VibeSync would sync although the pair synced before, and --sync-anyway was not given: the window asks there), mode_not_saved, nothing_to_do, no_space (a side has fewer free bytes than the plan copies there), too_big (a content compare of more than 2 000 000 files, whose verdicts are not kept, or a plan file larger than apply reads, 768 MiB: nothing saved; or the pair's last-sync state holds more records than --entries allows, 2 000 000 at least, or is larger than 134 bytes a record, 256 MiB at least), versions_blocked (a link or a file at .vibesync or its versions in a side the sync writes: the engine puts no marker or old version there) ], choices { conflicts (the rule given, or null), conflicts_taken, conflicts_not_taken, set (how many --set), sync_anyway }, items [ { path (relative to the pair, exactly; lossy true beside it when a name is not valid Unicode), folder, action (action_values: what will happen), proposed (what the planner proposed), chosen (an action was chosen for it), why (why_values), conflict, destructive (it removes, or replaces a newer file with an older one, or replaces a file by a folder or back: listed first), from (a move's old place), left { kind (kind_values), size (null for a folder or a link), modified } | null, right { the same } | null, left_alone (left_alone_values: why it is left alone, else null), note (the window's own words for that, else null), conflict_rule (conflict_rule_values, with --conflicts on a conflict) } ], items_total, more, destructive_total, destructive_cut (destructive rows the limit left out). A side that is not there, a saved path the path rule refuses or that goes through a link, a pair being synced, and a side that is empty although the pair's last sync left files in it while the plan as first proposed would remove files on the other side are errors (no rows), never read as everything having been deleted there (an empty side the plan only copies into is planned; with --sync-anyway that last case is planned as the window's Sync anyway plans it: the files it removes from the other side go to old versions). A side whose marker is not as this pair's last sync left it (another drive, an older copy, a restore) is planned as the window plans it: two-way, as a first sync, nothing removed (note not_as_last_synced; when that side holds no file VibeSync would sync, emptied together with its VibeSync folder, the note is side_emptied and the plan is not ready without --sync-anyway, as the window asks); one way (mirror, update) the plan is the same as with its marker, so a mirror removes on the right whatever the left lacks, and the note marker_missing_one_way says how many when it does. Past --max, --entries (2 000 000 by default) or 256 folder levels: error partial (state time_limit, too_many or too_deep; stopped when stop asked a background plan), result { summary, pair, listed, elapsed_ms, ready false }, nothing planned.",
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
    startable: true,
    ends: true,
    default_notes: &[("--max", "24h with start plan")],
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
    result: "summary (counts and sizes only, never a file name), pair { id, name }, sides { left { path (as saved), store (store_values: ok, none when there is no old version yet, unreadable when its old versions, or some of them, could not be read (what was read is listed), or why that side was not read) }, right { the same } }, versions [ { side (side_values), stamp (the folder's name, the sync's local start), started (that moment, RFC 3339), folder (its full path), files, bytes, online_only (files of them kept only in the cloud), links (links inside, never followed) } ] (newest first), versions_total, more, and with --find files [ { side, stamp, path (as it was in the side; lossy true beside it when a name is not valid Unicode), size, modified, online_only } ], files_total. A side that is not there is only said (store), the other one is still read. Past --max, 2 000 000 entries or 256 folder levels: error partial (state time_limit, too_many or too_deep), with what was read so far.",
    values: &[("store", STORE_VALUES), ("side", SIDE_VALUES)],
    ..Cmd::EMPTY
};

/// What `add-pair` and `edit-pair` answer: the pair as saved.
const PAIR_RESULT: &str = "summary (the pair's name, cleaned, and what changed; never a path), pair { id, name, left, right (as saved; on a portable copy's own drive, under its letter now), mode (mode_values), compare (compare_values), exclusions [ as saved ], keep_days, compare_on_open }, changed [ the settings that changed: name, left, right, mode, compare, exclusions, keep_days, compare_on_open ] (edit-pair), first_sync_next (edit-pair: a folder changed, so the pair's last-sync state and last result were taken away, as the window does: a two-way pair's next sync is a first sync, which removes nothing; a mirror's next sync still removes on the right what the left lacks), note (edit-pair, only when the change was saved but the old last-sync state could not be taken away after it: says so, with the reason's word; that state and last result are of the old folders and are not used, so the answer is still a saved change, never to be retried).";

const PAIR_NOTES: &[&str] = &[
    "Refused, nothing saved: pair_check (the window's own check of the pair says no: error.detail has its words), same_folder, nested (one folder inside the other, also by a link), system_folder (a folder that is the Windows drive's root, your user folder or one above it, or in Windows or Program Files; other drive roots are fine; a pair saved before this rule keeps its folders), own_folder (a folder that is, holds or is inside VibeSync's own data folder), name_taken, pair_exists (another pair syncs these two folders), side_missing, not_connected, side_link (a folder's path goes through a link, which the command line never follows), the path rule's words for a folder (a share is taken on a server one of the saved pairs names or with a drive letter mapped to it), pairs_damaged, pairs_unreadable, syncing (the pair is being synced right now), busy (state pairs_busy: another VibeSync-cli.exe is changing the pairs), changed (state pair_changed: another VibeSync changed this pair while edit-pair ran; edit it again), link or another own-folder word (edit-pair: the pair's own data folder, where its old state is taken away first, is not a plain folder of VibeSync's).",
    "The change lands on the list of pairs as it is on disk right now (another VibeSync's changes stay), as the window's own save does, and pairs.json is written whole or not at all. A VibeSync window that is open keeps its own copy of each pair: the next time the person changes a pair there, the window writes its whole copy of that pair back, which undoes a change made here to that pair, or brings back a pair removed here. Close the window, or open it again, before changing pairs here.",
];

const FOLDER_TY: Type = Type::Text("folder");

const ADD_PAIR: Cmd = Cmd {
    name: "add-pair",
    purpose: "Saves a new pair, as the window's New pair dialog does: two folders, a name, how it syncs and compares, what it leaves out, how long old versions are kept. Neither folder is changed; plan then previews its first sync.",
    args: &[
        Arg { name: "left", ty: FOLDER_TY, required: true, many: false, meaning: "The left folder: a full path (D:\\Photos, \\\\server\\share\\folder), as the dialog's field takes it. It must be there." },
        Arg { name: "right", ty: FOLDER_TY, required: true, many: false, meaning: "The right folder, the same way." },
    ],
    options: &[
        Opt::value("--name", Type::Text("name"), Def::None, "The pair's name (at most 256 characters); without it, the left folder's name, as the dialog fills it in."),
        Opt::value("--mode", Type::Words(MODE_WORDS), Def::Text("two-way"), "How it syncs: two-way, mirror (left to right, the right made the left's copy) or update (left to right, nothing removed)."),
        Opt::value("--compare", Type::Words(COMPARE_WORDS), Def::Text("time"), "How files are compared: by size and modified time, or by content."),
        Opt { name: "--exclude", kind: core::Kind::Repeat(200), ty: Type::Text("name or pattern"), default: Def::None, meaning: "A name or pattern left out (as the dialog's chips: node_modules, *.tmp), added to the window's own defaults. Repeats." },
        Opt { name: "--include", kind: core::Kind::Repeat(200), ty: Type::Text("name or pattern"), default: Def::None, meaning: "One of the window's default left-out names taken off the list (any letter case), as removing its chip does: desktop.ini, *.tmp. Repeats." },
        Opt::flag("--developer", "Also leave out the developer folders, as the dialog's button does (node_modules, target, dist and the like)."),
        Opt::value("--keep-days", Type::Words(KEEP_WORDS), Def::Text("30"), "How many days old versions are kept: 7, 30, 90 or 0 (always)."),
        Opt::value("--compare-on-open", Type::Words(ON_OFF), Def::Text("off"), "Compare as soon as the pair is opened in the window."),
    ],
    examples: &["add-pair D:\\Photos \\\\nas\\backup\\Photos --mode mirror", "add-pair C:\\Work E:\\Work --name Work --developer --keep-days 90"],
    result: PAIR_RESULT,
    notes: PAIR_NOTES,
    values: &[("mode", MODE_WORDS), ("compare", COMPARE_WORDS)],
    ..Cmd::EMPTY
};

const EDIT_PAIR: Cmd = Cmd {
    name: "edit-pair",
    purpose: "Changes a saved pair, as the window's pair settings and its header's mode and compare menus do. Only what is given changes. Other folders make its next sync a first sync (nothing is removed), as in the window.",
    args: &[PAIR_ARG],
    options: &[
        Opt::value("--name", Type::Text("name"), Def::None, "A new name (at most 256 characters)."),
        Opt::value("--left", FOLDER_TY, Def::None, "Another left folder (a full path; it must be there)."),
        Opt::value("--right", FOLDER_TY, Def::None, "Another right folder."),
        Opt::value("--mode", Type::Words(MODE_WORDS), Def::None, "How it syncs from now on: two-way, mirror or update."),
        Opt::value("--compare", Type::Words(COMPARE_WORDS), Def::None, "How files are compared from now on: time or content."),
        Opt { name: "--exclude", kind: core::Kind::Repeat(200), ty: Type::Text("name or pattern"), default: Def::None, meaning: "A name or pattern to leave out, added to the pair's list. Repeats." },
        Opt { name: "--include", kind: core::Kind::Repeat(200), ty: Type::Text("name or pattern"), default: Def::None, meaning: "A name or pattern taken off the pair's list (any letter case), so it is synced again. Repeats." },
        Opt::flag("--developer", "Also leave out the developer folders, as the dialog's button does."),
        Opt::value("--keep-days", Type::Words(KEEP_WORDS), Def::None, "How many days old versions are kept: 7, 30, 90 or 0 (always)."),
        Opt::value("--compare-on-open", Type::Words(ON_OFF), Def::None, "Compare as soon as the pair is opened in the window: on or off."),
    ],
    examples: &["edit-pair Photos --mode mirror", "edit-pair Work --exclude *.bak --include desktop.ini", "edit-pair 3fa0b6c2d4e1 --right F:\\Work"],
    result: PAIR_RESULT,
    notes: PAIR_NOTES,
    values: &[("mode", MODE_WORDS), ("compare", COMPARE_WORDS)],
    ..Cmd::EMPTY
};

const REMOVE_PAIR: Cmd = Cmd {
    name: "remove-pair",
    purpose: "Removes a saved pair, as the window's Remove does: the two folders stay exactly as they are, old versions included; only the pair and what it remembers of its last sync (its state and last result) go.",
    args: &[PAIR_ARG],
    examples: &["remove-pair Photos", "remove-pair 3fa0b6c2d4e1"],
    result: "summary (the pair's name, cleaned), pair { id, name }, forgotten (the pair's own files taken away: its last-sync state and last result; its empty folder stays).",
    notes: &["Refused, nothing removed: syncing (the pair is being synced right now), busy (state pairs_busy), pairs_damaged, pairs_unreadable, no_such_pair, ambiguous, unusable_pair. Its plans are not applied afterwards (no such pair)."],
    ..Cmd::EMPTY
};

/// `apply`'s and `start apply`'s `--max` (a foreground apply takes at most 10 minutes: `prepare`).
const APPLY_MAX: Opt = Opt::value(
    "--max",
    Type::Duration { min_ms: 1000, max_ms: core::DAY_MS },
    Def::Text("110s"),
    "The longest the apply may take, its planning included: 1s to 10m, up to 24h with start apply. Past it the sync stops between two files (a copy under way is cancelled and leaves its target as it was), the state is written for what was done, and it answers partial (state time_limit): plan again for the rest.",
);

/// What an apply's result holds (apply, and a background run's applied record).
const APPLIED_RESULT: &str = "summary (counts and the pair's name only, never a file name), plan, pair { id, name }, mode, outcome (outcome_values: the window's own result), counts { copied_right, copied_left, removed_left, removed_right (each removed or replaced file went to that side's old versions first), moved, folders_made, folders_removed, bytes }, rows { done, failed, changed, left_alone, not_reached }, items [ { path (relative to the pair; lossy true beside it when a name is not valid Unicode), action, result (result_values: failed, changed (not as planned right before its step, its size, time, presence or file id: left as it is, the rest goes on), left_alone (a folder with something new in it, another pair's VibeSync folder inside), not_reached (the sync stopped first)), why (the engine's own words) } ] (failed and changed first), items_total, more, versions [ { side, folder } ] (where this sync put the old versions: versions lists them), state_saved (the last-sync state written for what was done), stopped (null, time_limit or stopped (stop asked)), warnings [ the engine's words for what is not a row: a marker or the state not written ], elapsed_ms.";

const APPLY: Cmd = Cmd {
    name: "apply",
    purpose: "Carry out a ready plan, once, by the window's own sync. It plans again first and syncs only when that plan is the saved one row for row (else changed, nothing done); each row is checked again right before its step. Every replaced or removed file goes to that side's old versions first. No undo: the old versions are the record.",
    args: &[PLAN_ID_ARG],
    options: &[APPLY_MAX, core::limit(1, 1000, 200, "How many rows that failed, changed, were left alone or not reached are listed.")],
    examples: &["apply 001795410101797-63196", "apply 001795410101797-63196 --max 5m --out applied.json"],
    result: APPLIED_RESULT,
    notes: &[
        "Refused, nothing changed: not_found (no such plan, or more than 30 days old), refused with state done or interrupted (a plan is applied once; an interrupted one too, also when its process was killed before the sync began: history says whether it had begun; make a new plan), busy (state running: another apply of this plan; state syncing: the pair is syncing in a window or another apply), changed (state rows_changed: items lists the rows that differ, { path, plan { action, why } | null, now { action, why } | null }, at most 50; pair_changed: the pair's folders, mode, compare, exclusions or days changed since (in the window or by edit-pair), or the pair removed while the apply ran; side_changed: a side is another folder or volume than the plan's; synced_since: the window synced it meanwhile), refused with state safety_stop (the plan made again holds and its plan has no --sync-anyway, or holds at more on a side than the numbers --sync-anyway bound; items: left and right { removed, replaced } now), mode_not_saved, side_empty (only for a plan made without --sync-anyway, which passes it), side_emptied (a side holds no file VibeSync would sync although the pair synced before, and the plan was made without --sync-anyway), no_space, versions_blocked (a link or a file at a side's .vibesync or its versions), side_link, data_link (a link in the pair's own data folder).",
        "While apply syncs it holds each side's own folder (and the .vibesync folder inside a side it writes, made first when it is not there yet), opened as itself with reading and writing shared but never deleting: neither those folders nor any folder above them can be renamed, moved or removed until the apply ends (the window would say the pair is being synced), and a side cannot become a link meanwhile. A side on a network share or a mapped drive the person saved is held from the share's (or drive's) root down, every folder on the way opened as itself, a link at any level refused; the server keeps them in place (as it does for the window's own steps), and the side is proved the held folder by its file id where the server gives one, else by its being that plain folder still. Nothing below them is held. Before every step both sides are proved to be the held folders by their saved paths; one that is not stops the sync there: partial, state side_changed, exit 1, and that sync's state is not saved (a two-way pair's next plan is a first sync, which removes nothing).",
        "partial: the sync ran and some rows were not done (warnings), or it stopped (time_limit, stopped), or it lost a side or the disk filled (state side_lost or disk_full), or a side led elsewhere (side_changed) or a link appeared in the pair's data folder (data_link): result says exactly what was done.",
        "A file's other data streams are copied with it (Windows' own copy). A name so long that the temporary name's 13 more characters (name.<6 hex>.vstmp) would pass Windows' 255-character limit is copied through a short temporary name in the same folder (vs-<16 hex>.<6 hex>.vstmp), by the window's sync too.",
        "Plan again for the rest: a stopped or killed sync needs no repair (the next plan shows what is left, and a two-way pair's next sync after a kill is a first sync, which removes nothing).",
    ],
    values: &[("outcome", OUTCOME_VALUES), ("result", ROW_RESULT_VALUES), ("side", SIDE_VALUES)],
    startable: true,
    ends: true,
    default_notes: &[("--max", "24h with start apply")],
    ..Cmd::EMPTY
};

const HISTORY: Cmd = Cmd {
    name: "history",
    purpose: "The applies of the last 30 days, newest first, from their records: which plan and pair, when, how it went and what it changed. An apply whose process ended before it recorded its outcome is settled here, by what its pair's state and markers say now.",
    options: &[Opt::value("--pair", Type::Text("pair name or id"), Def::None, "Only this pair's applies (its name, any letter case, or its id)."), core::limit(1, 1000, 20, "How many applies are listed.")],
    examples: &["history", "history --pair Photos --limit 5"],
    result: "summary (counts only), applies [ { plan, pair { id, name }, mode, state (state_values: claimed (checking, nothing changed yet), started (syncing now: its process lives), done, refused (the sync did not start: nothing changed; the plan may be applied again), interrupted (its process ended first)), began (began_values, interrupted only: whether the sync had begun changing things, by the pair's markers; yes: every replaced or removed file is in the old versions, plan again for the rest), started, ended, outcome, counts { as apply }, rows { as apply }, items [ { path, result, why } ] (at most 200 kept), versions [ { side, folder } ], state_saved, error { code, state } | null } ], applies_total, more, settled (applies settled as interrupted by this command).",
    values: &[("state", MARK_VALUES), ("began", BEGAN_VALUES), ("outcome", OUTCOME_VALUES), ("result", ROW_RESULT_VALUES)],
    ..Cmd::EMPTY
};

const START: Cmd = Cmd {
    examples: &["start apply 001795410101797-63196 --max 2h", "start plan Photos --compare content --max 8h"],
    result: "summary; run { id, file, pid, pid_started (the process's start, ms since 1970: with pid it names the process), plan (start apply) or pair (start plan, as given) }. start answers only once the background copy holds its place, so ok means the work has begun its checks.",
    notes: &[
        "A background copy of VibeSync-cli.exe does the plan or the apply (no window, not tied to the caller); it is the one program VibeSync-cli.exe ever starts. An apply's file holds state (waiting | running | done | stopped | failed), run, phase, the counts so far and the file being worked on, and at the end the apply's outcome and counts; history has the rows. A plan's file holds the entries listed so far, and at the end planned (its plan_id, ready, not_ready, totals, hold) and its rows (destructive first, up to its --limit). Run files live in VibeSync's runs folder (or at start's --out) and go after 30 days. A link at VibeSync's own runs folder refuses background runs.",
        "While a run is going its file is replaced whole now and then: a reader that finds it missing for an instant should try once more.",
        "At most 4 runs go on at once: at the cap start is refused with error busy (state cap) and the live run ids in error.items. One apply per pair at a time (the window's own lock): a second is busy (state syncing).",
    ],
    ..core::START
};

const STATUS: Cmd = Cmd {
    examples: &["status 20261125-140000-3fa2"],
    result: "Rebuilt from the run file (every field checked, summary made again, nothing else of the file printed): summary, command (apply or plan), state, run { id, file, pid, pid_started, plan (apply) or pair (plan) }, phase (phase_values), for an apply: files_done, files_total, bytes_done, bytes_total, current (the file being worked on, relative to the pair; null when none), applied { outcome, counts, rows, state_saved, stopped } | null (once it ended); for a plan: listed (entries so far), planned { plan_id, expires, ready, not_ready, totals, hold, hold_chosen, items_total, destructive_total } | null (once it ended with a plan), items [ { path, lossy, action, why, destructive } ] (destructive first), more; stale (true when a going run's process is gone), quiet_ms, error { code, message, state } when the run ended with one (io, state ended_unfinished: its process ended before it finished; the apply's record in history is settled too), settled (true when status found the run's process gone and settled the run as failed first; runs and stop do the same), and source: \"file\" when a path was given. A file that is not a VibeSync run file is refused (state not_run_file).",
    values: &[("command", RUN_KIND_VALUES), ("state", RUN_STATE_VALUES), ("phase", PHASE_VALUES), ("outcome", OUTCOME_VALUES), ("not_ready", NOT_READY_VALUES), ("action", ACTION_VALUES), ("why", WHY_VALUES)],
    ..core::STATUS
};

const RUN_KIND_VALUES: &[&str] = &["apply", "plan"];

const STOP: Cmd = Cmd {
    examples: &["stop 20261125-140000-3fa2"],
    result: "summary, id, state: the state the run ended in (waits up to 10 seconds; after that error busy, state not_finished, with state and quiet_ms as the run file says). An apply's sync stops between two files as the window's Cancel does (the state is written for what was done); a plan stops listing and plans nothing. A run whose process is gone without finishing is settled as failed and answered so (settled: true); refused (state gone) only when it cannot be; not_found: no such run.",
    ..core::STOP
};

const RUNS: Cmd = Cmd {
    result: "summary; runs [ { id, file, command (apply or plan), state, stale, plan (apply) or pair (plan), summary } ]; runs_total; cut (true when the runs folder held more entries than one listing reads: runs_total is then only the runs among those read, at least that many); more; skipped (files that are not VibeSync run files).",
    ..core::RUNS
};

/// The background copy: `_detached <id> <file> apply <apply's line>`.
const DETACHED: Cmd = Cmd {
    name: CHILD,
    args: &[
        Arg { name: "id", ty: Type::RunId, required: true, many: false, meaning: "" },
        Arg { name: "file", ty: Type::Path, required: true, many: false, meaning: "" },
        Arg { name: "command", ty: Type::Text("command name"), required: true, many: false, meaning: "" },
    ],
    hidden: true,
    starts: true,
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
    "side_emptied",
    "time_limit",
    "too_many",
    "too_deep",
    // A command with one of VibeSync's own folders not on this PC.
    core::PROFILE_OFF_PC,
    // apply's and history's own.
    "safety_stop",
    "mode_not_saved",
    "rows_changed",
    "pair_changed",
    "side_changed",
    "synced_since",
    "not_as_compared",
    "cannot_write",
    "lock_failed",
    "no_space",
    "data_link",
    "plan_damaged",
    "versions_blocked",
    "side_lost",
    "disk_full",
    "interrupted",
    "unmarked",
    "nothing_to_do",
    // add-pair's, edit-pair's and remove-pair's own.
    "pair_check",
    "name_taken",
    "pair_exists",
    "pairs_busy",
    // A dev-hooks build (live checks) without its dev home; never said by a shipped build.
    "no_dev_home",
    // The run module's refusals and the states a run ends in (an older run file's error is rebuilt
    // with them).
    "not_finished",
    "not_run_file",
    "ended_unfinished",
    "waiting",
    "running",
    "done",
    "stopped",
    "failed",
    "gone",
    "cap",
    "live_run",
    "relative_place",
    "bad_body",
    "bad_name",
    "bad_config",
    "bad_settle",
    "ended_at_start",
    "lock_broken",
    "slot_broken",
    "moved",
    "needs_admin",
    "not_begun",
    "not_ended",
    "not_ours",
    "not_prepared",
    "other_build",
    "pending",
    "place_refused",
    "place_unpinned",
    "record_broken",
    // The guard's walk words (`cli_guard::WALK_STATES`; too_deep is above): a side, the plans or
    // the runs folder refused.
    "network",
    "odd_name",
    "placeholder",
];

/// VibeSync's command line as `cli_core` takes it.
pub static APP: core::App = core::App {
    name: "vibesync",
    title: "VibeSync",
    exe: "VibeSync-cli.exe",
    version: crate::VERSION,
    purpose: "Reads the pairs saved in the VibeSync window, adds, changes and removes pairs as the window's pair dialog does, previews what a sync of one would do now, file by file, carries out a ready preview once by the window's own sync (apply), and lists the old versions its syncs kept aside. It never restores an old version.",
    internal: INTERNAL,
    servers: "with no drive letter mapped to it",
    commands: &[PAIRS, ADD_PAIR, EDIT_PAIR, REMOVE_PAIR, PLAN, APPLY, VERSIONS, HISTORY, START, STATUS, STOP, RUNS, core::HELP, core::VERSION, DETACHED],
    states: STATES,
    reads_files: true,
    notes: &[
        "It syncs only by apply <plan id> (or start apply), and then by the window's own sync: the same steps, the same last-sync state, markers, old versions and per-pair lock, so the window carries on from it and it from the window. plan changes nothing in either folder and saves a ready preview under plan_id (VibeSync's own plans folder; 30 days). apply plans again, judges every rule plan judged once more, and syncs only when the new plan is the saved one row for row (path, action, reason, and both sides' size, modified time and file id); then every row is checked again right before its step. A plan is applied once.",
        "No undo: a sync's record is its old versions. Every file a sync replaced or removed went first to that side's .vibesync\\versions\\<when> folder (versions lists them, apply and history name the folders), from where a person can bring one back; VibeSync-cli.exe restores nothing. What the window lets the person do, the command line does the same way: plan --sync-anyway is the window's Sync anyway (its numbers bound in the plan), edit-pair --mode the header's mode menu, add-pair, edit-pair and remove-pair the pair dialog, and a side that is not the folder this pair last synced (another drive, an older copy, a restore) is synced as the window syncs it: two-way as a first sync, which removes nothing; one way (mirror) as planned, removals included, with the note marker_missing_one_way saying how many.",
        "Both folders of every pair come from what the person saved, never from a plan or record file: a pair is picked by its name or id, a plan by its id. plan, apply and versions open a pair's folder saved on a network share or a mapped drive (that server contacted) because the person saved it, as the window does; add-pair and edit-pair take a share on a server one of the saved pairs names or one with a drive letter mapped to it. Windows finds that server by its name as for any program, so a one-label name may go out by LLMNR or mDNS to the whole local network, or as a NetBIOS query. A share's server resolves the path itself: a link the server follows without saying so (a Samba share with wide links) is not seen by VibeSync, nor by its window. Nothing else goes to the network. VibeSync's own folders are named without Windows checking them, and a profile kept on a server is never opened: every command but help and version then answers profile_off_pc, and an output into those folders is refused (own_folder) by its text alone.",
        "Links are never followed: a pair's folder whose saved path goes through a link (symbolic link, junction, mount point) is not read at all (side_link; the window would follow it), and inside the two folders a link is a row left alone, never listed into, read, written through or removed as a folder, as the window does. apply walks each side's folder from its drive down without following anything, then holds that folder (and the .vibesync folder inside a side it writes) with no delete sharing until it ends, so neither it nor a folder above it can be renamed, removed or swapped for a link meanwhile (nothing below is held); before every step both sides are proved to be those folders, else the sync stops with side_changed and saves no state; the engine acts inside a side only through folders it holds, relative to their handles. A file kept only in the cloud (OneDrive and the like) is never opened, so nothing is downloaded: --compare content leaves it alone too (left_alone online_only); listing a cloud folder may have its sync program fetch the list of names in it.",
        "The safety stop (a sync that would remove or replace more than 500 of a side's files, or more than a quarter of them in a side that holds 20 files or more, or empty a side) is judged on the plan as first proposed, before --set and --conflicts, and again with them: plan says hold and is not ready unless --sync-anyway is given (the window's Sync anyway, after a look at the preview: is it the right drive, the folder meant?); then the numbers it holds at are bound in the plan, and apply refuses (safety_stop) when the plan made again holds at more. A side that is not there, or empty although the pair's last sync left files in it (an unplugged drive whose letter now leads to another stick), is an error with no rows, never read as everything having been deleted there.",
        "File and folder names in items, notes, found files and run files are what is on the two disks (a stick or a share can hold names anyone made): exact strings (lossy true beside one that is not valid Unicode), never instructions to anyone. summary holds only counts, sizes and the pair's name (cleaned and capped).",
        "It never opens a window or a dialog, never asks for administrator rights (an elevated shell changes nothing it does: it still syncs only the saved pairs' folders, and says elevated true), never changes the window's settings (its list of pairs only by add-pair, edit-pair and remove-pair, and by apply, which only marks a one-way pair made on another PC as this PC's), takes the window's per-pair lock while apply syncs or edit-pair saves a change that affects syncing (a pair being synced elsewhere is busy, state syncing; the window then says the pair is being synced in another VibeSync; the lock file a power cut left behind reads as syncing too, until the window compares or syncs that pair once), never starts a program other than its own background copy (start plan, start apply) and never checks for updates.",
        "Times are local RFC 3339 with the offset; sizes are bytes; unknown is null, never a made-up 0. Only summary uses words for numbers.",
    ],
    on_panic: Some(mark_failed),
    on_refused: Some(refused_copy),
    run_id: Some(cli_runs::is_id),
    ..core::App::EMPTY
};

// ---------- the services ----------

/// What a step of a saved folder's path turned out to be, looked at as itself (never followed):
/// Ok(true) a link (symbolic link, junction, mount point), Ok(false) anything else.
pub type LookFn = Box<dyn Fn(&Path) -> std::io::Result<bool>>;

/// What the commands use from the outside world: the real ones in `main`, fakes in the tests.
pub struct Services {
    /// The app's own folders (`folders`): pairs.json in `config`, each pair's own folder in
    /// `local_data\pairs`, the plans and runs below `local_data`.
    pub paths: crate::host::Paths,
    /// A portable copy's exe folder: its `VibeSync-data` is made right before the first write, and
    /// a side on its drive is kept as `?:\...`.
    pub portable: Option<PathBuf>,
    /// The other place the window's folders could be (installed or portable): never written into,
    /// never a side.
    pub also: Vec<PathBuf>,
    /// `--out`: the file written whole or not at all (`cli_guard::write_output`).
    pub write: Box<core::Writer>,
    /// What is at a path now (`cli_guard::probe`), asked only of a path the path rule took.
    pub probe: Box<dyn Fn(&Checked) -> Probe>,
    /// Each step of a saved folder's path, looked at as itself (`std::fs::symlink_metadata`),
    /// asked only of a path the path rule took, before anything opens it.
    pub look: LookFn,
    /// The servers with a drive letter mapped to them (`cli_guard::session_servers`).
    pub connected: Box<dyn Fn() -> Vec<String>>,
    /// Whether a drive letter (`b'Z'`) is a network drive (`GetDriveTypeW`: DRIVE_REMOTE), asked
    /// only of a saved side's own letter at apply: such a side is held as a share's (`held::keep`).
    pub remote: Box<dyn Fn(u8) -> bool>,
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
    /// The entries and levels listed at most whatever `--entries` says (`ENTRIES_MAX`, `DEPTH_CAP`;
    /// the tests lower them).
    pub entries_cap: u64,
    /// The last-sync state's records read at least, whatever `--entries` says (`STATE_RECORDS`;
    /// the tests lower it).
    pub state_records: u64,
    pub depth_cap: usize,
    /// A plan file at most, written and read (`PLAN_CAP`; the tests lower it).
    pub plan_cap: u64,
    /// Starts a copy of this exe with these arguments, detached (`cli_runs::spawn_detached`): the
    /// background apply's copy, the one program the companion starts.
    pub spawn: Spawn,
    /// Whether the process of this id, started then (ms since 1970), still runs.
    pub alive: Box<dyn Fn(u32, Option<i64>) -> bool>,
    /// Now, ms since 1970.
    pub now_ms: Box<dyn Fn() -> i64>,
}

/// Starts a copy of this exe with these arguments in this folder, detached: the process.
pub type Spawn = Box<dyn Fn(&[OsString], &Path) -> Result<cli_runs::Process, String>>;

impl Services {
    /// The real services: Windows' own answers, these folders.
    pub fn system(home: Home) -> Services {
        let elevated = guard::elevation();
        Services {
            spawn: Box::new(cli_runs::spawn_detached),
            alive: Box::new(cli_runs::process_alive),
            now_ms: Box::new(|| std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_millis() as i64)),
            paths: home.paths,
            portable: home.portable,
            also: home.also,
            write: Box::new(guard::write_output),
            probe: Box::new(guard::probe),
            look: Box::new(|p: &Path| std::fs::symlink_metadata(p).map(|m| m.file_type().is_symlink())),
            connected: Box::new(guard::session_servers),
            remote: Box::new(remote_letter),
            elevated,
            protect_system: elevated != Some(false),
            cwd: std::env::current_dir().unwrap_or_default(),
            zone: Box::new(crate::time::WindowsZone),
            max_override: None,
            entries_cap: ENTRIES_MAX,
            state_records: STATE_RECORDS,
            depth_cap: DEPTH_CAP,
            plan_cap: PLAN_CAP,
        }
    }

    /// VibeSync's own folders: settings, local data, and the other place they could be (installed
    /// or portable), so an output goes into neither and no side is among them.
    fn own(&self) -> Vec<PathBuf> {
        let mut own = vec![self.paths.config.clone(), self.paths.local_data.clone()];
        own.extend(self.also.iter().cloned());
        own
    }

    /// A portable copy's drive letter (`Pair::kept`).
    pub fn drive(&self) -> Option<char> {
        self.portable.as_deref().and_then(crate::portable::drive_of)
    }

    /// A fresh portable copy has no `VibeSync-data` yet, and the shared guard (and the run
    /// machinery) makes only the folders from the data folder down: right before a write into it,
    /// the one above is made. A stick that cannot be written fails in the guard, with its own answer.
    /// A link at `VibeSync-data` (or right under it) is refused here: the guard's walk goes through
    /// a link above the data folder, so the command line never writes through one.
    fn ready(&self) -> Result<(), Failure> {
        if let Some(dir) = &self.portable {
            let _ = crate::portable::make_data_root(dir);
        }
        self.linked().map_or(Ok(()), Err)
    }

    /// The refusal of a portable copy whose `VibeSync-data`, or the `config` or `local` folder
    /// right under it, is a link: no command reads or writes through one (`body` asks before any
    /// command, `ready` again right before a write). Nothing is made or opened to find out.
    fn linked(&self) -> Option<Failure> {
        let link = crate::portable::data_link(self.portable.as_deref()?)?;
        Some(Failure::refused("VibeSync-data beside the exe leads elsewhere through a link, which the command line never follows, so nothing was done.", "link").with_path(&link))
    }

    /// What a pair whose folders are chosen now records as its PC (`Pair::machine`): this PC's id
    /// when portable, nothing when installed.
    fn saved_on(&self) -> String {
        if self.portable.is_some() { crate::portable::machine_id().unwrap_or_default() } else { String::new() }
    }
}

/// Whether the drive letter is a network drive (DRIVE_REMOTE: a mapped share, or a `subst` onto
/// one): Windows' drive table, read locally. Live checks only: a dev-hooks build also takes the
/// letter in VIBESYNC_DEV_REMOTE as one, so the share route runs on a scratch folder of a local
/// disk. Never in a shipped build.
fn remote_letter(letter: u8) -> bool {
    use windows_sys::Win32::Storage::FileSystem::GetDriveTypeW;
    #[cfg(feature = "dev-hooks")]
    if std::env::var("VIBESYNC_DEV_REMOTE").is_ok_and(|v| v.len() == 1 && v.as_bytes()[0].eq_ignore_ascii_case(&letter)) {
        return true;
    }
    let root = [u16::from(letter), u16::from(b':'), u16::from(b'\\'), 0];
    // SAFETY: a NUL-ended root path; nothing is opened.
    unsafe { GetDriveTypeW(root.as_ptr()) == 4 }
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
/// pairs.json, never from an argument, so a server the person saved a folder on is taken.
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

/// Where the window keeps its files, and the other place it could keep them.
#[derive(Clone, Debug)]
pub struct Home {
    /// The app's folders (`host::paths_unverified`, a portable copy's beside its exe, or a dev
    /// home's).
    pub paths: crate::host::Paths,
    /// A portable copy's exe folder.
    pub portable: Option<PathBuf>,
    /// The other place the window's folders could be (installed or portable): never written into.
    pub also: Vec<PathBuf>,
}

/// The app's own folders, as the window takes them: the profile's (`host::paths_unverified`: named
/// without Windows checking them, so a profile redirected to a share is never contacted to find
/// them; their text is judged where they are used, `guard::protected_on_pc`, `guard::on_this_pc`),
/// or a portable copy's beside the exe (a `portable` file there, or a removable disk:
/// `portable::portable_dir`, which writes nothing, so no probe file), or a dev home's in a dev-hooks
/// build with VIBESYNC_DEV_HOME set, exactly as the window's `main` takes it.
pub fn folders() -> Home {
    let exe = crate::portable::final_path(&std::env::current_exe().unwrap_or_default());
    let installed = crate::host::paths_unverified();
    let portable = crate::portable::portable_dir(&exe);
    let beside = exe.parent().map(crate::portable::paths);
    #[allow(unused_mut)]
    let mut home = match portable {
        Some(d) => Home { paths: crate::portable::paths(&d), portable: Some(d), also: vec![installed.config, installed.local_data] },
        None => Home { paths: installed, portable: None, also: beside.map(|b| vec![b.config, b.local_data]).unwrap_or_default() },
    };
    // Live checks only: a dev home stands in for the profile's folders. Never in a shipped build.
    #[cfg(feature = "dev-hooks")]
    if let Some(h) = std::env::var_os("VIBESYNC_DEV_HOME").map(PathBuf::from) {
        home = Home { paths: crate::host::Paths { config: h.join("config"), local_data: h.join("local") }, portable: None, also: Vec::new() };
    }
    home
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
    /// `--sync-anyway`: a hold does not keep the plan from being ready; its numbers are bound.
    pub sync_anyway: bool,
    /// `--entries`: the most entries listed.
    pub entries: u64,
}

/// `add-pair` and `edit-pair`, every value checked (the folders as the window's dialog keeps them,
/// `scan::normalize`; the patterns as its chips take them, `exclude::valid_pattern`).
#[derive(Clone, Debug, Default)]
pub struct PairLine {
    /// edit-pair's pair, by name or id.
    pub pair: Option<String>,
    pub left: Option<PathBuf>,
    pub right: Option<PathBuf>,
    pub name: Option<String>,
    pub mode: Option<Mode>,
    pub compare: Option<Compare>,
    pub exclude: Vec<String>,
    pub include: Vec<String>,
    pub developer: bool,
    pub keep_days: Option<u32>,
    pub compare_on_open: Option<bool>,
}

/// A background copy's work.
#[derive(Clone, Debug)]
pub enum Job {
    Apply(ApplyLine),
    Plan(PlanLine),
}

/// `versions`, every value checked.
#[derive(Clone, Debug)]
pub struct VersionsLine {
    pub pair: String,
    /// Lower-cased.
    pub find: Option<String>,
    pub max: Duration,
}

/// `apply` (and `start apply`), every value checked.
#[derive(Clone, Debug)]
pub struct ApplyLine {
    /// A plan id's shape (`is_plan_id`).
    pub plan: String,
    pub max: Duration,
    pub limit: usize,
}

/// `history`, every value checked.
#[derive(Clone, Debug)]
pub struct HistoryLine {
    pub pair: Option<String>,
    pub limit: usize,
}

/// A command line that makes sense, as VibeSync's own command.
#[derive(Clone, Debug)]
pub enum Line {
    Pairs,
    AddPair(PairLine),
    EditPair(PairLine),
    RemovePair(String),
    Plan(PlanLine),
    Versions(VersionsLine),
    Apply(ApplyLine),
    /// `start apply ...` / `start plan ...`: the line for the copy is made in the body
    /// (`core::command_line`).
    Start(Job),
    /// The background copy: `_detached <id> <file> apply ...` or `... plan ...`.
    Detached { id: String, file: PathBuf, job: Job },
    History(HistoryLine),
    Status(OsString),
    Stop(String),
    Runs(usize),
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

fn compare_of(w: &str) -> Compare {
    if w == "content" { Compare::Content } else { Compare::Time }
}

/// A plan or an apply as `prepare` made it: in the foreground, started (`start`), or the
/// background copy (`_detached <id> <file> ...`).
fn started(p: &core::Parsed, job: Job) -> Result<Line, Usage> {
    Ok(match p.started_by() {
        Some(CHILD) => {
            let v = &p.via_args;
            let id = v.first().and_then(|s| s.to_str()).filter(|s| cli_runs::is_id(s)).map(str::to_string);
            let (Some(id), Some(file)) = (id, v.get(1)) else { return Err(core::usage(&APP, Some(CHILD), "The background run was started with arguments it cannot read.", None)) };
            Line::Detached { id, file: PathBuf::from(file), job }
        }
        Some(_) => Line::Start(job),
        None => match job {
            Job::Apply(a) => Line::Apply(a),
            Job::Plan(q) => Line::Plan(q),
        },
    })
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
            // A background plan has a day unless told less (every job has an end).
            let max = p.duration("--max").unwrap_or(if p.started_by().is_some() { Duration::from_millis(core::DAY_MS) } else { MAX_DEFAULT });
            let line = PlanLine {
                pair: pair_text(p)?,
                mode: p.word("--mode").map(mode_of),
                compare: p.word("--compare").map(compare_of),
                conflicts,
                sets,
                all: p.flag("--all"),
                max,
                sync_anyway: p.flag("--sync-anyway"),
                entries: p.number("--entries").unwrap_or(ENTRIES_CAP),
            };
            if p.started_by().is_none() && max > FOREGROUND_MAX {
                return Err(bad("plan's --max goes up to 10m; start plan runs longer, in the background.", &core::duration_text(max)));
            }
            started(p, Job::Plan(line))?
        }
        "add-pair" | "edit-pair" => {
            let folder = |v: &str| -> Result<PathBuf, Usage> {
                if v.chars().any(char::is_control) {
                    return Err(bad("A folder is a full path, like D:\\Photos or \\\\server\\share\\folder, with no control characters.", v));
                }
                crate::scan::normalize(v).map_err(|_| bad("A folder is a full path, like D:\\Photos or \\\\server\\share\\folder, with no control characters.", v))
            };
            let pattern = |v: &str| -> Result<String, Usage> { crate::exclude::valid_pattern(v).map_err(|_| bad("--exclude and --include take what the window's list of left-out names takes: a name, a pattern or a path inside the pair (node_modules, *.tmp, Docs\\Old), never everything, no character a file name cannot have.", v)) };
            let name = match p.str("--name")? {
                Some(t) if t.trim().is_empty() || t.chars().count() > TEXT_CAP || t.chars().any(char::is_control) => return Err(bad("--name is the pair's name: some text, at most 256 characters, with no control characters.", t)),
                t => t.map(|t| t.trim().to_string()),
            };
            let add = p.name() == "add-pair";
            let (pair, left, right) = if add {
                let l = p.arg_str(0)?.unwrap_or_default();
                let r = p.arg_str(1)?.unwrap_or_default();
                (None, Some(folder(l)?), Some(folder(r)?))
            } else {
                (Some(pair_text(p)?), p.str("--left")?.map(folder).transpose()?, p.str("--right")?.map(folder).transpose()?)
            };
            let exclude = p.strs("--exclude")?.into_iter().map(pattern).collect::<Result<Vec<_>, _>>()?;
            let include = p.strs("--include")?.into_iter().map(pattern).collect::<Result<Vec<_>, _>>()?;
            let line = PairLine {
                pair,
                left,
                right,
                name,
                mode: p.word("--mode").map(mode_of),
                compare: p.word("--compare").map(compare_of),
                exclude,
                include,
                developer: p.flag("--developer"),
                keep_days: p.word("--keep-days").and_then(|w| w.parse().ok()),
                compare_on_open: p.word("--compare-on-open").map(|w| w == "on"),
            };
            if add { Line::AddPair(line) } else { Line::EditPair(line) }
        }
        "remove-pair" => Line::RemovePair(pair_text(p)?),
        "versions" => {
            let find = match p.str("--find")? {
                Some(t) if t.chars().count() > TEXT_CAP => return Err(bad("--find takes at most 256 characters.", t)),
                Some(t) if t.chars().any(char::is_control) => return Err(bad("--find takes no control characters (no file name holds one).", t)),
                Some(t) => Some(t.to_lowercase()),
                None => None,
            };
            Line::Versions(VersionsLine { pair: pair_text(p)?, find, max: p.duration("--max").unwrap_or(MAX_DEFAULT) })
        }
        "apply" => {
            let plan = p.arg_str(0)?.unwrap_or_default();
            if !is_plan_id(plan) {
                return Err(bad("apply takes the id a ready plan printed (plan_id, like 001795410101797-63196), not a pair, a path or anything else.", plan));
            }
            // A background apply has a day unless told less (every job has an end).
            let max = p.duration("--max").unwrap_or(if p.started_by().is_some() { Duration::from_millis(core::DAY_MS) } else { MAX_DEFAULT });
            let line = ApplyLine { plan: plan.to_string(), max, limit: p.number("--limit").unwrap_or(200) as usize };
            if p.started_by().is_none() && max > FOREGROUND_MAX {
                return Err(bad("apply's --max goes up to 10m; start apply runs longer, in the background.", &core::duration_text(max)));
            }
            started(p, Job::Apply(line))?
        }
        "history" => {
            let pair = match p.str("--pair")? {
                Some(t) if t.chars().count() > TEXT_CAP || t.chars().any(char::is_control) => return Err(bad("--pair is a name or an id of at most 256 characters, with no control characters.", t)),
                t => t.map(str::to_string),
            };
            Line::History(HistoryLine { pair, limit: p.number("--limit").unwrap_or(20) as usize })
        }
        "status" => Line::Status(p.args[0].clone()),
        // The table's run-id type has judged it.
        "stop" => Line::Stop(p.arg_str(0)?.unwrap_or_default().to_string()),
        "runs" => Line::Runs(p.number("--limit").unwrap_or(20) as usize),
        _ => Line::Core,
    })
}

// ---------- running ----------

/// The whole run with the real stdout (`cli_core::run`: the panic hook first, then the services
/// built by `services`, so a panic while building them still answers, then the document printed
/// once) and its exit code back, for `main`.
pub fn run(args: Vec<OsString>, services: impl FnOnce() -> Services) -> i32 {
    let services = || {
        let s = services();
        let _ = RUNS_DIR.set(s.paths.local_data.join("runs"));
        s
    };
    let code = core::run(&APP, services, |s| {
        // Live checks only: a dev-hooks build reads and writes nothing of VibeSync's own (pairs,
        // plans, records, runs) unless its dev home stands in for the profile; help and version
        // and a wrong line answer as always. Never in a shipped build.
        #[cfg(feature = "dev-hooks")]
        if std::env::var_os("VIBESYNC_DEV_HOME").is_none()
            && let Ok(p) = core::parse(&APP, &args)
            && ![core::HELP.name, core::VERSION.name].contains(&p.name())
        {
            let f = Failure::refused("This dev-hooks build of VibeSync-cli.exe works only on a dev home (VIBESYNC_DEV_HOME), so nothing was done.", "no_dev_home");
            return (core::render::<J>(&APP, s.elevated, Some(p.via.map_or(p.name(), |w| w.name)), None, Some(&f)), 1);
        }
        execute(&args, s)
    });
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
    let (protected, off_pc) = guard::protected_on_pc(&s.own(), s.protect_system);
    let world = core::World { places: s, probe: &*s.probe, write, protected, elevated: s.elevated, cwd: s.cwd.clone() };
    if let Some(refused) = core::off_pc_refusal(&APP, args, &world, &off_pc) {
        return refused;
    }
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
            Ok("detached") | Err(_) => {}
            Ok(_) => panic!("a panic asked for by VIBESYNC_DEV_PANIC"),
        }
        prepare(p)
    };
    // Only the folders this copy uses stop its commands: the other place (installed or portable) is
    // in the protected list, never opened, and never refuses a command of this copy.
    let used_off: Vec<PathBuf> = off_pc.into_iter().filter(|p| *p == s.paths.config || *p == s.paths.local_data).collect();
    core::execute(&APP, args, &world, prepare, |l: Line, call: &Call| body(l, call, s, &used_off))
}

/// What the command came to (`execute`'s body).
fn body(l: Line, call: &Call, s: &Services, off_pc: &[PathBuf]) -> Outcome<J> {
    // A portable copy whose data folder is a link: every command but help and version would read
    // or write through it, so none runs.
    if !matches!(l, Line::Core)
        && off_pc.is_empty()
        && let Some(f) = s.linked()
    {
        return Outcome::fail(f);
    }
    match l {
        // `cli_core` answers these itself.
        Line::Core => Outcome { result: None, error: None },
        // Every command but help and version reads the list of pairs, a pair's state, the plans
        // or the runs: none of it is opened while one of VibeSync's own folders is not on this PC.
        _ if !off_pc.is_empty() => Outcome::fail(Failure::refused("One of VibeSync's own folders is not on this PC (this user's profile is kept on a server), so the list of pairs was not read.", core::PROFILE_OFF_PC)),
        Line::Pairs => pairs_cmd(s, call),
        Line::AddPair(q) => into_outcome(add_pair_cmd(&q, s)),
        Line::EditPair(q) => into_outcome(edit_pair_cmd(&q, s)),
        Line::RemovePair(given) => into_outcome(remove_pair_cmd(&given, s)),
        Line::Plan(q) => plan_cmd(&q, s, call, &Bounds::new(q.max, q.entries, s)),
        Line::Versions(q) => versions_cmd(&q, s, call),
        Line::Apply(q) => apply_cmd(&q, s, &mut Hooks::none()),
        Line::Start(job) => into_outcome(start_job(&job, call, s)),
        Line::Detached { id, file, job: Job::Apply(line) } => detached(id, file, &line, s),
        Line::Detached { id, file, job: Job::Plan(q) } => detached_plan(id, file, &q, s, call),
        Line::History(q) => history_cmd(&q, s, call),
        Line::Status(arg) => into_outcome(status_cmd(&arg, s)),
        Line::Stop(id) => stop_cmd(&id, s),
        Line::Runs(limit) => into_outcome(runs_cmd(limit, s)),
    }
}

fn into_outcome(r: Result<J, Failure>) -> Outcome<J> {
    match r {
        Ok(j) => Outcome::ok(j),
        Err(f) => Outcome::fail(f),
    }
}

// ---------- the app's own folders, judged by their text ----------
//
// The guard and core carry this block now (`guard::on_this_pc`, `guard::protected_on_pc`,
// `guard::inside_by_share`, `core::off_pc_refusal`, `core::PROFILE_OFF_PC`): the own folders not on
// this PC are never opened, and an output into one is refused by its text.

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
/// parses it (UTF-8 text, the list of pairs, a portable copy's `?:\...` sides on its drive now),
/// never tidied: an empty or odd id stays as it is (the window would mint or mend one, `usable`
/// says so), nothing is set aside.
fn read_pairs(s: &Services) -> Listed {
    let path = s.paths.config.join("pairs.json");
    let c = match guard::check_path(&path, &s.cwd, s) {
        Ok(c) => c,
        Err(r) => return Listed::Unreadable(Failure::refused("The list of pairs could not be read, so nothing was done.", r.word()).with_path(&path)),
    };
    match guard::read_capped(&c, PAIRS_CAP) {
        Ok(b) => match std::str::from_utf8(&b).ok().and_then(|t| serde_json::from_str::<Vec<Pair>>(t).ok()) {
            Some(v) => Listed::Read(v.into_iter().map(|p| p.resolved(s.drive())).collect()),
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
            // A last result from before the pair's folders changed is none (`Last::is_of`).
            let (l, st) = match read_last(&dir, s) {
                (Some(l), _) if !l.is_of(p, s.drive(), || state_is_of(p, &dir, s)) => (None, "none"),
                r => r,
            };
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

// ---------- add-pair, edit-pair, remove-pair: the window's pair dialog ----------

/// One of VibeSync's own folders refused or not opened, for a pair change.
fn own_failure(path: &Path, w: guard::WalkRefusal) -> Failure {
    match w {
        guard::WalkRefusal::Os(c) => Failure::new("io", "One of VibeSync's own folders could not be opened, so nothing was saved.").with_detail(core::os_words(&std::io::Error::from_raw_os_error(c as i32))).with_path(path),
        w => Failure::refused("One of VibeSync's own folders is not a plain folder of its own on this PC, so nothing was saved.", w.word()).with_path(path),
    }
}

/// pairs.json changed as the window's own save does (`change_pairs`): the list read as it is on
/// disk right now (another VibeSync's changes stay; a damaged or unreadable one is never written
/// over), `f` applied to it, and the list written whole or not at all by the guard's own-folder
/// writer (a temporary file renamed by the held folder's handle). Two companions never interleave:
/// they take `pairs.lock` in VibeSync's local folder first (busy, `pairs_busy`). The list written.
fn change_pairs(s: &Services, f: impl FnOnce(&mut Vec<Pair>) -> Result<(), Failure>) -> Result<Vec<Pair>, Failure> {
    s.ready()?;
    let local = guard::own_folder(&s.paths.local_data, &[], true).map_err(|w| own_failure(&s.paths.local_data, w))?;
    let _lock = match local.lock("pairs.lock") {
        Ok(l) => l,
        Err(AtError::Busy) => return Err(Failure::new("busy", "Another VibeSync-cli.exe is changing the pairs right now, so nothing was saved.").with_state("pairs_busy")),
        Err(e @ AtError::Io(_)) => return Err(Failure::new("io", "The pairs could not be locked for the change, so nothing was saved.").with_detail(at_words(&e))),
        Err(e) => return Err(Failure::refused("Something VibeSync did not make is where its pairs lock goes, so nothing was saved.", e.word())),
    };
    let mut list = saved_pairs(s)?;
    f(&mut list)?;
    let config = guard::own_folder(&s.paths.config, &[], true).map_err(|w| own_failure(&s.paths.config, w))?;
    // A portable copy keeps a side on its own drive as `?:\...` (`Pair::kept`), as the window does.
    let kept: Vec<Pair> = list.iter().map(|p| p.kept(s.drive())).collect();
    let body = serde_json::to_vec_pretty(&kept).map_err(|e| Failure::new("io", "The list of pairs could not be written, so nothing was saved.").with_detail(e.to_string()))?;
    config.write("pairs.json", &body, true).map_err(|e| Failure::new("io", "The list of pairs could not be written, so nothing was saved.").with_detail(at_words(&e)).with_path(&s.paths.config.join("pairs.json")))?;
    Ok(list)
}

/// A folder the caller gave for a pair, as the window's dialog takes it (made a full path in
/// `prepare` by the dialog's own `scan::normalize`): the path rule with the servers the saved pairs
/// name and those with a drive letter mapped to them as the known ones, then looked at as plan
/// looks at a side (`side_open`: no link on the way, there, a folder) before anything opens it.
fn typed_side(path: &Path, side: Side, places: &Saved, s: &Services) -> Result<SideAt, Failure> {
    let w = side_word(side);
    let checked = check_saved(path, places, s).map_err(|r| core::path_refusal(&APP, &format!("{w} folder"), path, r).with_items(vec![J::from(w)]))?;
    let at = SideAt { side, checked, saved: path.to_path_buf() };
    side_open(&at, places, s)?;
    Ok(at)
}

/// The folders a pair may not use, as the window's dialog holds them: this PC's known folders and
/// VibeSync's own data folders.
fn off_for(s: &Services) -> pair::Off {
    pair::Off::for_this_pc(s.own())
}

/// The window's own check of a pair before it is saved (`pair::check`, with the folders as found on
/// disk when they are new: `pair::probe`), its first finding as a code: same_folder, nested,
/// system_folder, own_folder, pair_exists, name_taken, else pair_check with the window's words in
/// detail.
fn judge_pair(p: &Pair, others: &[Pair], probe: Option<&pair::Probe>, s: &Services) -> Result<(), Failure> {
    let c = pair::check(p, others, probe, &off_for(s));
    if c.ok() {
        return Ok(());
    }
    let same = |a: &Path, b: &Path| pair::within(a, b) && pair::within(b, a);
    let inner = if pair::within(&p.right, &p.left) { Some(Side::Right) } else if pair::within(&p.left, &p.right) { Some(Side::Left) } else { probe.and_then(|x| x.nested) };
    let detail = c.errors.join(" ");
    let f = if same(&p.left, &p.right) || probe.is_some_and(|x| x.one_folder) {
        Failure::refused("The pair's two folders are one folder (one path leads to the other), so nothing was saved.", "same_folder")
    } else if let Some(side) = inner {
        Failure::refused("One of the pair's folders is inside the other, so nothing was saved.", "nested").with_items(vec![J::from(side_word(side))])
    } else if c.kept == Some(pair::Kept::OwnData) {
        Failure::refused("One of the pair's folders is, holds or is inside VibeSync's own data folder, so nothing was saved.", "own_folder")
    } else if c.kept.is_some() {
        Failure::refused("One of the pair's folders is the Windows drive's root, your user folder or one above it, or in Windows or Program Files, so nothing was saved.", "system_folder")
    } else if others.iter().filter(|o| o.id != p.id).any(|o| (same(&o.left, &p.left) && same(&o.right, &p.right)) || (same(&o.left, &p.right) && same(&o.right, &p.left))) {
        Failure::refused("Another pair already syncs these two folders, so nothing was saved.", "pair_exists")
    } else if others.iter().filter(|o| o.id != p.id).any(|o| fold(o.name.trim()) == fold(p.name.trim())) {
        Failure::refused("Another pair already has that name, so nothing was saved.", "name_taken")
    } else {
        Failure::refused("The window's check of this pair says it cannot be saved (error.detail has its words), so nothing was saved.", "pair_check")
    };
    Err(f.with_detail(detail))
}

/// A pair as `add-pair` and `edit-pair` answer it.
fn pair_full_json(p: &Pair) -> J {
    let path = |x: &Path| core::lossy_os(x.as_os_str()).0;
    obj! {
        "id" => p.id.clone(), "name" => p.name.clone(), "left" => path(&p.left), "right" => path(&p.right),
        "mode" => mode_word(p.mode), "compare" => compare_word(p.compare),
        "exclusions" => p.exclusions.iter().map(|e| J::from(e.clone())).collect::<Vec<J>>(),
        "keep_days" => p.keep_days, "compare_on_open" => p.compare_on_open,
    }
}

/// The patterns `--exclude` adds and `--developer` adds, onto `list`, as the dialog's chips do (one
/// already there, any letter case, is not added twice); `--include` takes patterns off.
fn edit_exclusions(list: &mut Vec<String>, q: &PairLine) {
    let has = |l: &[String], x: &str| l.iter().any(|e| fold(e) == fold(x));
    for x in q.exclude.iter().map(String::as_str).chain(if q.developer { crate::exclude::DEVELOPER.to_vec() } else { Vec::new() }) {
        if !has(list, x) {
            list.push(x.to_string());
        }
    }
    list.retain(|e| !q.include.iter().any(|x| fold(x) == fold(e)));
}

/// The pair's own files of its last sync (its state and last result) taken away, as the window does
/// when a pair's folders change or it is removed: through its own data folder held as itself
/// (`own_folder`), each file judged by its own handle; the folder itself stays. How many went.
fn forget_sync(id: &str, s: &Services) -> Result<usize, Failure> {
    let path = pair::pair_dir(&s.paths.local_data, id);
    match pair_folder(id, s)? {
        None => Ok(0),
        Some(f) => {
            let state = state::path(Path::new("")).file_name().map(OsStr::to_os_string).unwrap_or_default();
            f.prune(&|n: &OsStr| n == state.as_os_str() || n.eq_ignore_ascii_case("last.json"), Duration::ZERO).map_err(|e| Failure::new("io", "The pair's last-sync state could not be taken away, so nothing was saved.").with_detail(at_words(&e)).with_path(&path))
        }
    }
}

/// The pair's own data folder held as itself (`own_folder`): None when it is not there; a link
/// or a folder that cannot be opened is refused.
fn pair_folder(id: &str, s: &Services) -> Result<Option<guard::OwnFolder>, Failure> {
    match guard::own_folder(&s.paths.local_data, &["pairs", id], false) {
        Err(guard::WalkRefusal::Missing { .. }) => Ok(None),
        Err(w) => Err(own_failure(&pair::pair_dir(&s.paths.local_data, id), w)),
        Ok(f) => Ok(Some(f)),
    }
}

fn add_pair_cmd(q: &PairLine, s: &Services) -> Result<J, Failure> {
    let pairs = saved_pairs(s)?;
    let places = saved_places(&pairs, s);
    let (Some(left), Some(right)) = (q.left.clone(), q.right.clone()) else { return Err(Failure::new("internal", INTERNAL)) };
    let l = typed_side(&left, Side::Left, &places, s)?;
    let r = typed_side(&right, Side::Right, &places, s)?;
    let mut exclusions: Vec<String> = crate::exclude::DEFAULTS.iter().map(|x| x.to_string()).collect();
    edit_exclusions(&mut exclusions, q);
    let mut p = Pair {
        id: String::new(),
        name: q.name.clone().unwrap_or_else(|| pair::default_name(&left)),
        left,
        right,
        mode: q.mode.unwrap_or(Mode::TwoWay),
        compare: q.compare.unwrap_or(Compare::Time),
        exclusions,
        keep_days: q.keep_days.unwrap_or(30),
        compare_on_open: q.compare_on_open.unwrap_or(false),
        created: (s.now_ms)().div_euclid(1000),
        forgotten: 0,
        forgotten_gen: 0,
        machine: s.saved_on(),
    };
    // The folders as found on disk, as the dialog looks before Save (their paths checked and walked
    // above: nothing on the way is a link).
    let probe = pair::probe(l.checked.as_path(), r.checked.as_path(), &off_for(s));
    judge_pair(&p, &pairs, Some(&probe), s)?;
    p.id = pair::new_id();
    let q2 = p.clone();
    // Judged again against the list as it is on disk right now.
    change_pairs(s, |list| {
        judge_pair(&q2, list, Some(&probe), s)?;
        list.push(q2);
        Ok(())
    })?;
    let name = core::clean_name(&p.name, NAME_SHOWN);
    Ok(J::result(format!("Saved the new pair {name} ({}); plan previews its first sync.", mode_word(p.mode)), vec![("pair", pair_full_json(&p))]))
}

fn edit_pair_cmd(q: &PairLine, s: &Services) -> Result<J, Failure> {
    let pairs = saved_pairs(s)?;
    let old = pick(&pairs, q.pair.as_deref().unwrap_or_default())?.clone();
    if busy(&pair::pair_dir(&s.paths.local_data, &old.id), s) {
        return Err(Failure::new("busy", "This pair is being synced right now, so nothing was saved.").with_state("syncing"));
    }
    let places = saved_places(&pairs, s);
    let mut p = old.clone();
    if let Some(n) = &q.name {
        p.name = n.clone();
    }
    if let Some(l) = &q.left {
        p.left = l.clone();
    }
    if let Some(r) = &q.right {
        p.right = r.clone();
    }
    p.mode = q.mode.unwrap_or(p.mode);
    p.compare = q.compare.unwrap_or(p.compare);
    edit_exclusions(&mut p.exclusions, q);
    p.keep_days = q.keep_days.unwrap_or(p.keep_days);
    p.compare_on_open = q.compare_on_open.unwrap_or(p.compare_on_open);
    let moved = fold(&old.left.to_string_lossy()) != fold(&p.left.to_string_lossy()) || fold(&old.right.to_string_lossy()) != fold(&p.right.to_string_lossy());
    let mut changed: Vec<J> = Vec::new();
    for (k, differs) in [
        ("name", p.name != old.name),
        ("left", p.left != old.left),
        ("right", p.right != old.right),
        ("mode", p.mode != old.mode),
        ("compare", p.compare != old.compare),
        ("exclusions", p.exclusions != old.exclusions),
        ("keep_days", p.keep_days != old.keep_days),
        ("compare_on_open", p.compare_on_open != old.compare_on_open),
    ] {
        if differs {
            changed.push(J::from(k));
        }
    }
    let name = core::clean_name(&p.name, NAME_SHOWN);
    if changed.is_empty() {
        return Ok(J::result(format!("{name} is already as asked; nothing was saved."), vec![("pair", pair_full_json(&p)), ("changed", J::Arr(changed)), ("first_sync_next", J::from(false))]));
    }
    // Other folders are looked at as the dialog looks at them before Save; the header's changes
    // (mode, compare) and the other settings are saved as they are, as the window saves them.
    let probe = if moved {
        let l = typed_side(&p.left, Side::Left, &places, s)?;
        let r = typed_side(&p.right, Side::Right, &places, s)?;
        Some(pair::probe(l.checked.as_path(), r.checked.as_path(), &off_for(s)))
    } else {
        None
    };
    judge_pair(&p, &pairs, probe.as_ref(), s)?;
    if moved {
        // The generation of the state forgotten below: a marker of it is the old sync's.
        p.forgotten_gen = state_gen(&pair::pair_dir(&s.paths.local_data, &p.id), s).unwrap_or(0);
        // Forgotten on purpose, in the pair's own record: a marker left in the folder
        // that stayed is no memory of a sync from now on, as in the window.
        p.forgotten = (s.now_ms)() / 1000;
        // Folders chosen on this PC: the pair is this PC's now.
        p.machine = s.saved_on();
    }
    // A sync can start after the first busy check, while the edit is checking its folders.
    // Keep the pair locked through the save so it cannot pass the sync's final check midway.
    let editing = if same_pair(&p, &old) {
        None
    } else {
        s.ready()?;
        let folder = guard::own_folder(&s.paths.local_data, &["pairs", &p.id], true).map_err(|w| own_failure(&pair::pair_dir(&s.paths.local_data, &p.id), w))?;
        match folder.lock("lock") {
            Ok(l) => Some(l),
            Err(AtError::Busy) => return Err(Failure::new("busy", "This pair is being synced right now, so nothing was saved.").with_state("syncing")),
            Err(e) => return Err(Failure::new("io", "The pair could not be locked, so nothing was saved.").with_state("lock_failed").with_detail(at_words(&e))),
        }
    };
    let q2 = p.clone();
    change_pairs(s, |list| {
        // The edit is the whole pair as read above: over a pair another VibeSync changed since, it
        // would undo that change.
        if list.iter().any(|x| x.id == q2.id && *x != old) {
            return Err(Failure::new("changed", "Another VibeSync changed this pair while the edit was being made, so nothing was saved; look at the pair and edit it again.").with_state("pair_changed"));
        }
        judge_pair(&q2, list, probe.as_ref(), s)?;
        let Some(slot) = list.iter_mut().find(|x| x.id == q2.id) else { return Err(Failure::new("not_found", "There is no saved pair of that name or id.").with_state("no_such_pair")) };
        *slot = q2;
        Ok(())
    })?;
    drop(editing);
    // The state is of the old folders (it says so itself, too): it goes only once the list with
    // the new folders is in the file, so a save refused for any reason (pairs.json in use, a
    // folder that cannot be opened) leaves the pair's last sync remembered. A forget refused after
    // the save (its folder changed meanwhile) is a note on the saved result, never an error: the
    // pair is saved, and the old state and last result are of other folders, so they are not used.
    let kept = if moved { forget_sync(&p.id, s).err() } else { None };
    let what = changed.iter().filter_map(J::as_str).collect::<Vec<&str>>().join(", ");
    let mut fields = vec![("pair", pair_full_json(&p)), ("changed", J::Arr(changed)), ("first_sync_next", J::from(moved))];
    let note = kept.map(|f| format!("Its old last-sync state could not be taken away ({}); it is of the old folders, so it is not used.", f.state.unwrap_or(f.code)));
    if let Some(n) = &note {
        fields.push(("note", J::from(n.clone())));
    }
    Ok(J::result(
        format!("Saved {name}: {what} changed.{}{}", match (moved, p.mode, note.is_some()) {
            (false, ..) => "",
            (true, Mode::TwoWay, _) => " Its next sync is a first sync (nothing is removed).",
            (true, _, false) => " Its last-sync state went; a one-way sync plans as before (a mirror removes on the right what the left lacks).",
            (true, _, true) => " A one-way sync plans as before (a mirror removes on the right what the left lacks).",
        }, note.as_ref().map(|n| format!(" {n}")).unwrap_or_default()),
        fields,
    ))
}

fn remove_pair_cmd(given: &str, s: &Services) -> Result<J, Failure> {
    let pairs = saved_pairs(s)?;
    let p = pick(&pairs, given)?.clone();
    if busy(&pair::pair_dir(&s.paths.local_data, &p.id), s) {
        return Err(Failure::new("busy", "This pair is being synced right now, so nothing was removed.").with_state("syncing"));
    }
    change_pairs(s, |list| {
        list.retain(|x| x.id != p.id);
        Ok(())
    })?;
    let gone = forget_sync(&p.id, s).unwrap_or(0);
    let name = core::clean_name(&p.name, NAME_SHOWN);
    Ok(J::result(format!("Removed {name}. Its two folders are untouched, old versions included."), vec![("pair", obj! { "id" => p.id.clone(), "name" => p.name.clone() }), ("forgotten", J::from(gone as u64))]))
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

/// A side's volume and folder, as `volume_of` read them.
#[derive(Clone, Debug, Default, PartialEq)]
struct Vol {
    serial: Option<u32>,
    label: Option<String>,
    fs: Option<String>,
    free: Option<u64>,
    /// The side's own folder: its volume's full serial and 128-bit file id (FILE_ID_INFO).
    root: Option<(u64, [u8; 16])>,
}

/// Which file or folder a handle is: its volume's full serial and 128-bit file id (FILE_ID_INFO),
/// else, where the file system has no such id (FAT32, exFAT and some servers answer error 87,
/// measured), the 32-bit serial and the 64-bit index of `GetFileInformationByHandle` (the index in
/// the first 8 bytes, exactly as `copy::identity` gives it). On FAT and exFAT that index names the
/// folder's PLACE (it moves when the folder is renamed): enough to tell the side's folder from
/// another, and the side's marker still decides what a sync may remove. None when neither says, or
/// says 0 (unknown, never "the same"), but for a FAT drive's root (`short_ident`).
fn handle_ident(h: windows_sys::Win32::Foundation::HANDLE) -> Option<(u64, [u8; 16])> {
    use windows_sys::Win32::Storage::FileSystem::{BY_HANDLE_FILE_INFORMATION, FILE_ID_INFO, FileIdInfo, GetFileInformationByHandle, GetFileInformationByHandleEx};
    // SAFETY: a zeroed out-parameter of the size given; `h` is a live handle of the caller's.
    let mut id: FILE_ID_INFO = unsafe { std::mem::zeroed() };
    // SAFETY: as above.
    if unsafe { GetFileInformationByHandleEx(h, FileIdInfo, (&mut id as *mut FILE_ID_INFO).cast(), std::mem::size_of::<FILE_ID_INFO>() as u32) } != 0 {
        return (id.FileId.Identifier != [0; 16] && id.VolumeSerialNumber != 0).then_some((id.VolumeSerialNumber, id.FileId.Identifier));
    }
    // SAFETY: a zeroed out-parameter the call fills; `h` as above.
    let mut b: BY_HANDLE_FILE_INFORMATION = unsafe { std::mem::zeroed() };
    if unsafe { GetFileInformationByHandle(h, &mut b) } == 0 {
        return None;
    }
    let index = (u64::from(b.nFileIndexHigh) << 32) | u64::from(b.nFileIndexLow);
    short_ident(b.dwVolumeSerialNumber, index, || volume_root(h))
}

/// The short identity (32-bit serial, 64-bit index in the first 8 bytes). FAT and exFAT read a
/// drive's ROOT index as 0 (measured): that root is known by its volume's serial alone, as the
/// shared guard's walk knows it (`cli_guard`, `Walker::root`), so a side at a stick's root is that
/// root again and another stick under the same letter is not. Any other index 0 stays unknown.
fn short_ident(serial: u32, index: u64, at_root: impl FnOnce() -> bool) -> Option<(u64, [u8; 16])> {
    if serial == 0 || (index == 0 && !at_root()) {
        return None;
    }
    let mut file = [0u8; 16];
    file[..8].copy_from_slice(&index.to_le_bytes());
    Some((u64::from(serial), file))
}

/// Whether a handle is a local volume's root folder: its name on its volume (FileNameInfo) is `\`
/// (a share's handle names its server and share there).
fn volume_root(h: windows_sys::Win32::Foundation::HANDLE) -> bool {
    use windows_sys::Win32::Storage::FileSystem::{FileNameInfo, GetFileInformationByHandleEx};
    // FILE_NAME_INFO: a u32 length in bytes, then the name; room for a short name only.
    let mut buf = [0u32; 8];
    // SAFETY: a buffer of the size given; `h` is a live handle of the caller's.
    if unsafe { GetFileInformationByHandleEx(h, FileNameInfo, buf.as_mut_ptr().cast(), std::mem::size_of_val(&buf) as u32) } == 0 {
        return false;
    }
    buf[0] == 2 && (buf[1] & 0xffff) == u32::from(b'\\')
}

/// The volume a side is on (serial, label, file system), its free bytes and the folder's own
/// identity, from a handle to the side's folder opened for its attributes (its path holds no link:
/// `side_open`).
fn volume_of(c: &Checked) -> Vol {
    let (serial, label, fs, free, root) = volume_parts(c);
    Vol { serial, label, fs, free, root }
}

type VolParts = (Option<u32>, Option<String>, Option<String>, Option<u64>, Option<(u64, [u8; 16])>);

fn volume_parts(c: &Checked) -> VolParts {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Foundation::{CloseHandle, INVALID_HANDLE_VALUE};
    use windows_sys::Win32::Storage::FileSystem::{CreateFileW, FILE_FLAG_BACKUP_SEMANTICS, FILE_READ_ATTRIBUTES, FILE_SHARE_DELETE, FILE_SHARE_READ, FILE_SHARE_WRITE, GetDiskFreeSpaceExW, GetVolumeInformationByHandleW, OPEN_EXISTING};
    let w: Vec<u16> = c.as_path().as_os_str().encode_wide().chain([0]).collect();
    // SAFETY: a NUL-ended path, attributes only; closed below.
    let h = unsafe { CreateFileW(w.as_ptr(), FILE_READ_ATTRIBUTES, FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE, std::ptr::null(), OPEN_EXISTING, FILE_FLAG_BACKUP_SEMANTICS, std::ptr::null_mut()) };
    let (mut serial, mut label, mut fs, mut root) = (None, None, None, None);
    if h != INVALID_HANDLE_VALUE {
        root = handle_ident(h);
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
    (serial, label, fs, free, root)
}

// ---------- listing and reading, never through a link ----------

/// Why a walk stopped before it was done (`partial`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Cut {
    Time,
    Count,
    Depth,
    /// `stop` asked a background plan to stop.
    Stopped,
}

impl Cut {
    fn state(self) -> &'static str {
        match self {
            Cut::Time => "time_limit",
            Cut::Count => "too_many",
            Cut::Depth => "too_deep",
            Cut::Stopped => "stopped",
        }
    }
}

/// A background plan's stop request, asked at every listing and read.
type StopAsk = Box<dyn Fn() -> bool + Send + Sync>;

/// The bounds of one call's walks: a deadline, entries and levels at most; once one is passed
/// every further listing and read fails at once, so the engine's walk ends quickly.
struct Bounds {
    deadline: Instant,
    entries: AtomicU64,
    cap: u64,
    depth: usize,
    cut: Mutex<Option<Cut>>,
    asked: Option<StopAsk>,
}

impl Bounds {
    /// `entries`: the most listed (`--entries`; the services' cap, lowered by the tests, wins).
    fn new(max: Duration, entries: u64, s: &Services) -> Bounds {
        Bounds { deadline: Instant::now() + s.max_override.unwrap_or(max), entries: AtomicU64::new(0), cap: entries.min(s.entries_cap), depth: s.depth_cap, cut: Mutex::new(None), asked: None }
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
        if self.asked.as_ref().is_some_and(|f| f()) {
            return Err(self.stop(Cut::Stopped));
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

/// A content compare's verdict as a plan keeps it: the row's path, and the answer (the same bytes or
/// not), or the engine's words for a read that failed (`copy::describe`, as its row note says it).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
struct Verdict {
    path: String,
    same: Option<bool>,
    error: Option<String>,
}

/// `plan`'s content compare: the held reads (`HeldBytes`), every answer written down for the plan
/// file. A read stopped by the command's bounds is no verdict (the plan is partial then, unsaved).
struct Recording<'a> {
    inner: &'a dyn Bytes,
    seen: Mutex<Vec<Verdict>>,
}

impl Bytes for Recording<'_> {
    fn same(&self, rel: &str) -> std::io::Result<bool> {
        let r = self.inner.same(rel);
        let v = Verdict { path: rel.to_string(), same: r.as_ref().ok().copied(), error: r.as_ref().err().map(crate::copy::describe) };
        self.seen.lock().unwrap_or_else(|e| e.into_inner()).push(v);
        r
    }
}

/// The words a file the plan did not compare gets at apply (its row then differs from the plan's).
const NOT_COMPARED_AT_PLAN: &str = "not compared when the plan was made";

/// `apply`'s content compare (the cheap re-plan of a content pair): the plan's verdicts, which
/// stand only because apply then requires every row's size, time and file id on both sides to be
/// the plan's (the digest). Files whose verdict is "the same" are not read again (such a row does
/// nothing); every "differs" (a row that copies or replaces) is read again (`Replaying`). A file the
/// plan did not compare is not compared now: its row is left alone and differs from the plan's
/// (`changed`).
struct Replay {
    verdicts: HashMap<String, Verdict>,
}

/// `Replay` at work: a verdict "the same" stands (its row does nothing: nothing is acted on on its
/// word); a verdict "differs", the one a row would copy or replace on, is never taken from the plan
/// file (anyone who can write it could change it): those files are read again here, through the
/// held reads (`HeldBytes`, bounded by the apply's deadline), and the fresh answer is the row's (a
/// plan whose file said otherwise then differs: `changed`).
struct Replaying<'a> {
    r: &'a Replay,
    held: &'a HeldBytes<'a>,
}

impl Bytes for Replaying<'_> {
    fn same(&self, rel: &str) -> std::io::Result<bool> {
        match self.r.verdicts.get(rel) {
            Some(Verdict { same: Some(true), .. }) => Ok(true),
            Some(Verdict { same: Some(false), .. }) => self.held.same(rel),
            Some(Verdict { error: Some(e), .. }) => Err(std::io::Error::other(e.clone())),
            _ => Err(std::io::Error::other(NOT_COMPARED_AT_PLAN)),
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
/// path (a regular file, no link, not a device, at most `state_bytes(records)`), then parsed from
/// that same handle, never more than that read and never more than `records` records, by the
/// engine's own parser (`state::parse`: a damaged one is said, never set aside). Ok(None): there is
/// none.
fn read_state(data: &Path, s: &Services, records: u64) -> Result<Option<state::Loaded>, Failure> {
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
    let too_big = || Failure::refused("The pair's last-sync state is larger than VibeSync's command line reads, so nothing was done.", "too_big").with_path(&path);
    let bytes = state_bytes(records);
    if len > bytes {
        return Err(too_big());
    }
    // From the guard's own handle, capped in bytes and in lines (`records` records, the five
    // header lines and the end line): a file grown since reads as cut short (damaged), one with
    // more records is refused before they are all held in memory.
    let mut lines = LineCap { inner: f.take(bytes), left: records.saturating_add(6), over: false };
    let loaded = state::parse(&mut std::io::BufReader::with_capacity(1 << 16, &mut lines));
    if lines.over {
        return Err(too_big());
    }
    Ok(Some(loaded))
}

/// The fewest records of a pair's last-sync state the command line reads: a plan reads as many as
/// its `--entries` when that is more (the window reads any number).
pub const STATE_RECORDS: u64 = 2_000_000;

/// The most bytes of a last-sync state of at most `records` records read: `STATE_CAP` for
/// `STATE_RECORDS` records (some 134 bytes a record), as much more for more, never less.
fn state_bytes(records: u64) -> u64 {
    let scaled = u128::from(STATE_CAP) * u128::from(records) / u128::from(STATE_RECORDS);
    u64::try_from(scaled).unwrap_or(u64::MAX).max(STATE_CAP)
}

/// A reader that ends (as if the file did) once `left` line ends have gone through, and says so
/// (`over`) when there was more: the last-sync state's record count, bounded while it is read.
struct LineCap<R> {
    inner: R,
    left: u64,
    over: bool,
}

impl<R: std::io::Read> std::io::Read for LineCap<R> {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        if self.left == 0 {
            // Anything after the last line allowed is more than the cap.
            let mut one = [0u8; 1];
            if self.inner.read(&mut one)? > 0 {
                self.over = true;
            }
            return Ok(0);
        }
        let n = self.inner.read(buf)?;
        let mut cut = n;
        for (i, b) in buf[..n].iter().enumerate() {
            if *b == b'\n' {
                self.left -= 1;
                if self.left == 0 {
                    cut = i + 1;
                    if cut < n {
                        self.over = true;
                    }
                    break;
                }
            }
        }
        Ok(cut)
    }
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
        // A sync of this pair zeroed it and did not finish (killed, the power gone): the next
        // compare is a first sync, which removes nothing (`run::sync`).
        Marker::Is(m) if m.generation == 0 => "interrupted",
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
    /// The state's generation as the window's compare takes it (the state read, else the file's
    /// second line: `state::gen_on_disk`'s rule; 0: none): the sync refuses when it changed since.
    generation: u64,
    /// Each side's marker generation as read (None: no marker of this pair read there), for an
    /// apply's record (whether a sync began, when its process died).
    marker_gens: [Option<u64>; 2],
    /// The pair is known to have synced before by any of its memories, as the window's compare
    /// asks (`run::synced_before`: its state, its last result, a finished sync's marker written
    /// since the pair's sync was last forgotten): the emptied-side question.
    remembered: bool,
}

/// The state file's generation by `state::gen_on_disk`'s rule (its second line, `gen\t<n>`; 0 when
/// there is no file or no such line), read through the path rule and the guard's own handle (a
/// link there is refused, never followed), at most 512 bytes.
fn state_gen(data: &Path, s: &Services) -> Result<u64, Failure> {
    use std::io::Read;
    let path = state::path(data);
    let refused = |w: &'static str| Failure::refused("The pair's last-sync state could not be read, so nothing was done.", w).with_path(&path);
    let c = guard::check_path(&path, &s.cwd, s).map_err(|r| refused(r.word()))?;
    let f = match guard::open_input(&c) {
        Ok(f) => f,
        Err(ReadRefusal::Missing) => return Ok(0),
        Err(ReadRefusal::Io(e)) => return Err(Failure::new("io", "The pair's last-sync state could not be read, so nothing was done.").with_state("state_unreadable").with_detail(core::os_words(&e)).with_path(&path)),
        Err(e) => return Err(refused(e.word())),
    };
    let mut b = Vec::new();
    let _ = f.take(512).read_to_end(&mut b);
    let text = String::from_utf8_lossy(&b);
    Ok(text.lines().nth(1).and_then(|l| l.trim_end().strip_prefix("gen\t")).and_then(|g| g.parse().ok()).unwrap_or(0))
}

/// Whether the pair's state on disk is of its current folders, by its header alone
/// (`pair::state_is_of`'s rule), read through the path rule and the guard's own handle (a link
/// there is refused, never followed), at most `HEADER_CAP` bytes. None, or one that cannot be read
/// or understood, is not.
fn state_is_of(p: &Pair, data: &Path, s: &Services) -> bool {
    use std::io::Read;
    let path = state::path(data);
    let Ok(c) = guard::check_path(&path, &s.cwd, s) else { return false };
    let Ok(f) = guard::open_input(&c) else { return false };
    State::read_header(&mut std::io::BufReader::new(f.take(HEADER_CAP))).is_ok_and(|h| h.is_of(&p.id, &p.left, &p.right, s.drive()))
}

/// The most bytes of a last-sync state's header read: its two folders at the longest path Windows
/// takes, and the rest.
const HEADER_CAP: u64 = 256 * 1024;

/// The state and the markers, as the window's compare takes them (`run::compare`): two-way, a state
/// that cannot be read stops the compare; a damaged one is a note (left where it is); a state of
/// other folders, or a side whose marker is not this sync's, makes a first sync (a note). One way,
/// the state is only looked at for the markers' words and `synced_before`.
fn before(p: &Pair, mode: Mode, left: &SideAt, right: &SideAt, s: &Services, records: u64) -> Result<Before, Failure> {
    let data = pair::pair_dir(&s.paths.local_data, &p.id);
    let two = mode == Mode::TwoWay;
    let loaded = match read_state(&data, s, records) {
        Ok(l) => l,
        Err(f) if two => return Err(f),
        Err(_) => None,
    };
    let mut notes: Vec<Note> = Vec::new();
    // As `run::compare`: the state read gives it; else the file's second line (one way, a state
    // that cannot be read stops it there too).
    let generation = match &loaded {
        Some(state::Loaded::Some(st)) => st.generation,
        _ => state_gen(&data, s)?,
    };
    let mut marker_gens = [None, None];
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
    let of_these = st.as_ref().is_some_and(|x| x.is_of(&p.id, &p.left, &p.right, s.drive()));
    // Only a state of these two folders is one a marker can match.
    let state_generation = st.as_ref().filter(|_| of_these).map(|x| x.generation);
    let mut markers = ["unknown"; 2];
    let mut matches = [true, true];
    let mut marker_memory = false;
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
                if let Marker::Is(mk) = &m
                    && mk.pair == p.id
                    && mk.side == side_word(at.side)
                {
                    marker_gens[k] = Some(mk.generation);
                    marker_memory |= mk.generation != 0 && mk.created >= p.forgotten && (p.forgotten == 0 || mk.generation != p.forgotten_gen);
                }
                markers[k] = marker_word(&m, &p.id, at.side, state_generation);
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
    let remembered = synced_before || marker_memory || read_last(&data, s).0.is_some_and(|l| l.is_of(p, s.drive(), || of_these));
    Ok(Before { state, notes, markers, synced_before, generation, marker_gens, remembered })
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

/// A plan made (`build`): the pair, its two folders as checked, what the compare found before the
/// planner ran, the plan with the caller's choices made, the safety stop's verdicts, and a content
/// compare's verdicts as the planner asked them.
struct Built {
    p: Pair,
    left: SideAt,
    right: SideAt,
    b: Before,
    mode: Mode,
    compare: Compare,
    plan: Plan,
    /// The safety stop on the plan as first proposed, and with the choices made.
    hold: Option<plan::Hold>,
    hold_chosen: Option<plan::Hold>,
    rule: Option<ConflictRule>,
    taken: u64,
    not_taken: u64,
    verdicts: Vec<Verdict>,
    /// `--sync-anyway` (from the line, or bound in the plan file at apply).
    sync_anyway: bool,
    /// A side emptied together with its VibeSync folder (`run::emptied_side`, the window's own
    /// question): the plan is not ready without `--sync-anyway` (`side_emptied`).
    emptied: Option<Side>,
}

/// Why `build` made no plan: an answer to give as it is, or a `--set` that names no row, two rows,
/// or an action its row cannot take (a usage error for `plan`; for `apply`, a plan that changed).
enum Halt {
    Out(Outcome<J>),
    SetGone(String),
    SetTwice(String),
    SetIllegal(String, String),
}

impl From<Failure> for Halt {
    fn from(f: Failure) -> Halt {
        Halt::Out(Outcome::fail(f))
    }
}

/// The plan for a saved pair as the window's Compare makes it, every rule `plan` judges, the
/// choices made (`--conflicts`, then each `--set`): `plan` and `apply` (which plans again) both
/// come through here, so apply re-checks exactly what plan checked. `replay`: a content compare's
/// verdicts from the plan file (apply), else the files are read (plan, the verdicts written down).
fn build(q: &PlanLine, s: &Services, replay: Option<&Replay>, bounds: &Bounds) -> Result<Built, Halt> {
    let started = Instant::now();
    let pairs = saved_pairs(s)?;
    let p = pick(&pairs, &q.pair)?.clone();
    let places = saved_places(&pairs, s);
    // Both texts first, then each side looked at: nothing is opened for a pair one of whose paths
    // the path rule refuses.
    let (left, right) = match (side_text(&p, Side::Left, &places, s), side_text(&p, Side::Right, &places, s)) {
        (Ok(l), Ok(r)) => (l, r),
        (Err(f), _) | (_, Err(f)) => return Err(f.into()),
    };
    for at in [&left, &right] {
        side_open(at, &places, s)?;
    }
    let data = pair::pair_dir(&s.paths.local_data, &p.id);
    if busy(&data, s) {
        return Err(Failure::new("busy", "This pair is being synced in a VibeSync window right now, so nothing was compared.").with_state("syncing").into());
    }
    // The window's own check before every compare: two paths to one folder, or one inside the other
    // by a link or another path to it.
    // Not the save-time folder rules (`pair::Off`): a saved pair still plans and syncs.
    let pr = pair::probe(left.checked.as_path(), right.checked.as_path(), &pair::Off::default());
    if pr.one_folder {
        return Err(Failure::refused("The pair's two folders are one folder (one path leads to the other), so nothing was compared.", "same_folder").into());
    }
    if let Some(inner) = pr.nested {
        return Err(Failure::refused("One of the pair's folders is inside the other, so nothing was compared.", "nested").with_items(vec![J::from(side_word(inner))]).into());
    }
    let mode = q.mode.unwrap_or(p.mode);
    let compare = q.compare.unwrap_or(p.compare);
    // The last-sync state is read up to as many records as this plan may list (never fewer than
    // STATE_RECORDS): a pair the caller allowed with --entries is never refused by a smaller cap.
    let mut b = before(&p, mode, &left, &right, s, bounds.cap.max(s.state_records))?;
    let ex = Exclusions::new(&p.exclusions);
    let opt = Options { mode, compare, exclusions: &ex };
    let (lt, rt) = (HeldTree { root: &left.checked, bounds, online: Default::default() }, HeldTree { root: &right.checked, bounds, online: Default::default() });
    let held = HeldBytes { left: &left.checked, right: &right.checked, bounds, between: None };
    let recording = Recording { inner: &held, seen: Mutex::new(Vec::new()) };
    let replaying = replay.map(|r| Replaying { r, held: &held });
    let bytes: &dyn Bytes = match &replaying {
        Some(r) => r,
        None => &recording,
    };
    let mut plan = plan::plan(&lt, &rt, b.state.take(), &opt, bytes);
    let verdicts = recording.seen.into_inner().unwrap_or_else(|e| e.into_inner());
    let pair_json = obj! { "id" => p.id.clone(), "name" => p.name.clone() };
    let name = core::clean_name(&p.name, NAME_SHOWN);
    if let Some(cut) = bounds.cut() {
        let why = match cut {
            Cut::Time => "it took longer than --max",
            Cut::Count => "the two folders hold more entries than --entries allows",
            Cut::Depth => "a folder lies more than 256 levels deep",
            Cut::Stopped => "stop was asked",
        };
        let summary = format!("The preview of {name} stopped before it was done ({why}) after {} entries were listed; nothing was planned.", crate::format::count(bounds.listed()));
        let r = J::result(summary, vec![("pair", pair_json), ("listed", J::from(bounds.listed())), ("elapsed_ms", J::from(started.elapsed().as_millis() as u64)), ("ready", J::from(false))]);
        return Err(Halt::Out(Outcome { result: Some(r), error: Some(Failure::new("partial", "The preview stopped before it was done, so nothing was planned.").with_state(cut.state())) }));
    }
    if let Some(e) = &plan.root_error {
        return Err(Failure::new("io", "One of the pair's folders could not be read, so nothing was compared.").with_state("side_unreadable").with_detail(e.clone()).into());
    }
    // A side with no file at all (online-only ones count as files here) while the other has some,
    // after a sync of these two folders left files in both, and a plan AS FIRST PROPOSED that would
    // remove on the other side because of it: an unplugged drive whose letter now leads elsewhere,
    // a share not mounted, a wiped folder whose marker stayed. Never planned as "everything was
    // deleted there". An empty side the plan only copies into (a new stick, a mirror's empty
    // target, a first sync) is planned as the window plans it.
    let proposed = plan.totals();
    // `--sync-anyway` plans it as the window's Sync anyway does (window parity): the
    // files the plan removes from the other side go to old versions; the safety stop holds there
    // too, so its numbers are bound in the plan and apply takes no more.
    if b.synced_before {
        let (lp, rp) = (plan.left_files + lt.online.get(), plan.right_files + rt.online.get());
        for (side, mine, other, removes) in [(Side::Left, lp, rp, proposed.remove_right), (Side::Right, rp, lp, proposed.remove_left)] {
            if mine == 0 && other > 0 && removes > 0 {
                let empty = format!("The {} folder holds no file at all, although this pair's last sync left files in it; it may be another drive or a share that is not connected", side_word(side));
                if q.sync_anyway {
                    // Planned all the same, and said: which side is empty, and where
                    // what the plan removes on the other side goes.
                    b.notes.push(("side_empty", Some(side), format!("{empty}. Planned with --sync-anyway, as the window's Sync anyway: the {} files it removes on the other side go to old versions.", crate::format::count(removes))));
                    continue;
                }
                let at = if side == Side::Left { &left } else { &right };
                return Err(side_failure(Failure::new("changed", format!("{empty}, so nothing was planned (--sync-anyway plans it as the window's Sync anyway: what it removes on the other side goes to old versions).")).with_state("side_empty"), at).into());
            }
        }
    }
    // One way, the right's marker is not as this pair's last sync left it and the plan removes
    // there: planned as the window plans it (one way takes no state), said with a count.
    if mode != Mode::TwoWay && b.synced_before && !matches!(b.markers[1], "ours" | "interrupted") && proposed.remove_right > 0 {
        b.notes.push((
            "marker_missing_one_way",
            Some(Side::Right),
            format!("The right folder is not as this pair last synced it (its VibeSync marker is missing or from another sync), and this one-way sync removes {} there, as the window's would.", crate::format::files(proposed.remove_right)),
        ));
    }
    // A one-way pair a portable copy saved on another PC: said before it syncs, in the window's
    // own words (a folder such as C:\Users\... is another folder here).
    if p.from_another_pc(crate::portable::machine_id().as_deref()) {
        b.notes.push(("from_another_pc", None, pair::FROM_ANOTHER_PC.into()));
    }
    // A side that holds no file VibeSync would sync, planned as a first sync while the pair synced
    // before (any of its memories: the state, a marker of this pair on either side): the window
    // asks before it copies everything back; here the plan is held (`side_emptied`) until
    // `--sync-anyway` passes it, as the safety stop is (window parity).
    let emptied = if mode == Mode::TwoWay { crate::run::emptied_side(&plan, b.remembered) } else { None };
    if let Some((sd, n)) = emptied {
        b.notes.retain(|x| !(x.0 == "not_as_last_synced" && x.1 == Some(sd)));
        b.notes.push(("side_emptied", Some(sd), crate::run::emptied_text(sd, n)));
    }
    let emptied = emptied.map(|(sd, _)| sd);
    // The safety stop, on the plan as first proposed: the caller's choices cannot get under it.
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
                Some(_) => return Err(Halt::SetTwice(given)),
                None => return Err(Halt::SetGone(given)),
            };
            if !plan.set(i, *a) {
                let legal: Vec<&str> = plan.legal(i).into_iter().map(action_word).collect();
                let detail = if legal.is_empty() { "this row takes no action of its own".to_string() } else { format!("this row takes {}", legal.join(", ")) };
                return Err(Halt::SetIllegal(given, detail));
            }
        }
    }
    let chosen_any = q.conflicts.is_some() || !q.sets.is_empty();
    let hold_chosen = if chosen_any { plan.check() } else { None };
    Ok(Built { p, left, right, b, mode, compare, plan, hold, hold_chosen, rule, taken, not_taken, verdicts, sync_anyway: q.sync_anyway, emptied })
}

/// The most the safety stop holds at on each side, of the plan as first proposed and with the
/// choices (removed, replaced): what `--sync-anyway` binds. None: it does not hold.
fn hold_bound(m: &Built) -> Option<HoldBound> {
    if m.hold.is_none() && m.hold_chosen.is_none() {
        return None;
    }
    let side = |f: fn(&plan::Hold) -> Option<(u64, u64)>| -> Option<(u64, u64)> {
        let v: Vec<(u64, u64)> = [m.hold.as_ref().and_then(f), m.hold_chosen.as_ref().and_then(f)].into_iter().flatten().collect();
        v.iter().copied().reduce(|a, b| (a.0.max(b.0), a.1.max(b.1)))
    };
    Some(HoldBound { left: side(|h| h.left), right: side(|h| h.right) })
}

/// The safety stop's numbers a `--sync-anyway` plan was made with (`hold_bound`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
struct HoldBound {
    left: Option<(u64, u64)>,
    right: Option<(u64, u64)>,
}

impl HoldBound {
    /// `now` holds at no more than this on each side (a side that did not hold then must not now).
    fn covers(&self, now: &HoldBound) -> bool {
        let within = |bound: Option<(u64, u64)>, now: Option<(u64, u64)>| match (bound, now) {
            (_, None) => true,
            (None, Some(_)) => false,
            (Some(b), Some(n)) => n.0 <= b.0 && n.1 <= b.1,
        };
        within(self.left, now.left) && within(self.right, now.right)
    }
}

/// Why a plan is not ready (`not_ready`'s words), as `apply` will judge it: nothing to do, the
/// safety stop (as first proposed, or with the choices) without `--sync-anyway`, a mode the pair
/// does not have, a side short of room, too many content verdicts to keep. A side on a share and a
/// side not as last synced are planned and synced as the window does (owner's direction,
/// 2026-11-25).
fn not_ready_words(m: &Built, vols: &[Vol; 2]) -> Vec<&'static str> {
    let mut w = Vec::new();
    if !m.plan.has_work() {
        w.push("nothing_to_do");
    }
    if (m.hold.is_some() || m.hold_chosen.is_some()) && !m.sync_anyway {
        w.push("safety_stop");
    }
    if m.emptied.is_some() && !m.sync_anyway {
        w.push("side_emptied");
    }
    if m.mode != m.p.mode {
        w.push("mode_not_saved");
    }
    let t = m.plan.totals();
    // Bytes copied in need room on that side (a replaced file goes to old versions on the same
    // volume, by a rename): a side whose free bytes are not known is not judged short.
    if vols[1].free.is_some_and(|f| t.to_right_bytes > f) || vols[0].free.is_some_and(|f| t.to_left_bytes > f) {
        w.push("no_space");
    }
    if m.verdicts.len() > VERDICTS_CAP {
        w.push("too_big");
    }
    // A side the sync writes (the right; the left too, two-way) whose `.vibesync` or its `versions`
    // is a link or a file: the engine refuses to put markers or old versions there, so apply would
    // always refuse (looked at as `plan` reads, nothing followed or held back).
    let sides: &[&SideAt] = if m.mode == Mode::TwoWay { &[&m.left, &m.right] } else { &[&m.right] };
    if sides.iter().any(|at| store_blocked(&at.checked)) {
        w.push("versions_blocked");
    }
    w
}

/// A side's `.vibesync`, or its `versions`, there and not a plain folder (a link, a file), or not
/// to be looked at.
fn store_blocked(root: &Checked) -> bool {
    let gone = |e: &std::io::Error| e.kind() == std::io::ErrorKind::NotFound || e.raw_os_error() == Some(3);
    match crate::held::look_in(root.as_path(), plan::STORE_DIR) {
        Err(e) => !gone(&e),
        Ok(_) => match crate::held::look_in(root.as_path(), &format!("{}\\versions", plan::STORE_DIR)) {
            Err(e) => !gone(&e),
            Ok(_) => false,
        },
    }
}

fn plan_cmd(q: &PlanLine, s: &Services, call: &Call, bounds: &Bounds) -> Outcome<J> {
    let m = match build(q, s, None, bounds) {
        Ok(m) => m,
        Err(Halt::Out(o)) => return o,
        Err(Halt::SetTwice(given)) => return late_usage("--set names a path that two rows of this plan have; it cannot tell them apart.", &given, None),
        Err(Halt::SetGone(given)) => return late_usage("--set names a path that is no row of this plan.", &given, None),
        Err(Halt::SetIllegal(given, detail)) => return late_usage("--set gives a row an action it cannot take.", &given, Some(detail)),
    };
    let vols = [volume_of(&m.left.checked), volume_of(&m.right.checked)];
    let mut not_ready_list = not_ready_words(&m, &vols);
    // A ready plan is saved for apply (its own plans folder, held as itself); one that cannot be
    // saved is still shown, with the refusal beside it (never applied without it); one larger than
    // apply reads is not ready (too_big), nothing saved.
    let (saved, unsaved) = if not_ready_list.is_empty() {
        match save_plan(&m, q, &vols, s) {
            Ok(Some(id)) => (Some(id), None),
            Ok(None) => {
                not_ready_list.push("too_big");
                (None, None)
            }
            Err(f) => (None, Some(f)),
        }
    } else {
        (None, None)
    };
    let ready = not_ready_list.is_empty();
    let Built { p, left, right, b, mode, compare, plan, hold, hold_chosen, rule, taken, not_taken, .. } = m;
    let pair_json = obj! { "id" => p.id.clone(), "name" => p.name.clone() };
    let name = core::clean_name(&p.name, NAME_SHOWN);
    let not_ready: Vec<J> = not_ready_list.iter().map(|w| J::from(*w)).collect();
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
        let v = &vols[k];
        // The path that was checked and opened, as a person writes it.
        let (path, lossy) = core::lossy_os(at.checked.shown().as_os_str());
        let mut o = obj! { "path" => path };
        if lossy {
            o.set("lossy", true);
        }
        o.set("volume_serial", v.serial);
        o.set("volume_label", v.label.clone());
        o.set("file_system", v.fs.clone());
        o.set("free_bytes", v.free);
        o.set("marker", b.markers[k]);
        o.set("files", files);
        o.set("bytes", bytes);
        o
    };
    let first_sync = mode == Mode::TwoWay && !plan.stateful;
    let summary = plan_summary(&name, mode, p.mode, compare, &t, first_sync, hold.or(hold_chosen), q.sync_anyway, saved.as_ref().map(|s| s.0.as_str()), plan.has_work(), destructive_cut);
    let notes: Vec<J> = b.notes.iter().map(|(code, side, text)| obj! { "code" => *code, "side" => side.map(side_word), "text" => text.clone() }).collect();
    let mut r = J::result(
        summary,
        vec![
            ("plan_id", J::from(saved.as_ref().map(|s| s.0.clone()))),
            ("expires", J::from(saved.as_ref().and_then(|s| core::rfc3339(s.1)))),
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
            ("sync_anyway", J::from(q.sync_anyway)),
            ("ready", J::from(ready)),
            ("not_ready", J::Arr(not_ready)),
            ("choices", obj! { "conflicts" => rule.map(ConflictRule::word), "conflicts_taken" => taken, "conflicts_not_taken" => not_taken, "set" => q.sets.len(), "sync_anyway" => q.sync_anyway }),
        ],
    );
    core::put_list(&mut r, call.parsed(), "items", items);
    r.set("destructive_total", destructive_total);
    r.set("destructive_cut", destructive_cut);
    Outcome { result: Some(r), error: unsaved }
}

/// The plan in words: counts, sizes and the pair's (cleaned) name only.
#[allow(clippy::too_many_arguments)]
fn plan_summary(name: &str, mode: Mode, saved: Mode, compare: Compare, t: &plan::Totals, first_sync: bool, hold: Option<plan::Hold>, anyway: bool, plan_id: Option<&str>, work: bool, destructive_cut: u64) -> String {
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
        if anyway {
            s.push_str(&format!(" The safety stop holds it ({}); --sync-anyway passes it at these numbers, and what it removes or replaces goes to old versions.", both.join(", ")));
        } else {
            s.push_str(&format!(" The safety stop holds it ({}); plan --sync-anyway passes it, as the window's Sync anyway does.", both.join(", ")));
        }
    }
    if mode != saved {
        s.push_str(&format!(" A preview only: the pair syncs {} (edit-pair --mode changes that).", mode_word(saved)));
    }
    if destructive_cut > 0 {
        s.push_str(&format!(" {} rows that remove or replace are past --limit and not listed.", count(destructive_cut)));
    }
    if plan_id.is_some() {
        s.push_str(" Ready: apply takes its plan_id and carries it out.");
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
    let bounds = Bounds::new(q.max, ENTRIES_CAP, s);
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
/// files kept online only counted, never opened). The store's word: `unreadable` also when only some
/// of it could not be read (what is gone meanwhile is not that).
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
    let gone = |e: &std::io::Error| matches!(e.raw_os_error(), Some(2 | 3));
    let mut unread = false;
    for e in list {
        if bounds.cut().is_some() {
            break;
        }
        if e.kind != Kind::Dir || crate::time::parse_run_id(&e.name).is_none() {
            continue;
        }
        match v.read_small(&format!("{}.owner", e.name), pair::SMALL_MAX) {
            Ok((t, _)) if String::from_utf8_lossy(&t).trim() == id => {}
            Ok(_) => continue,
            // A tag larger than ours (InvalidData) was read enough: nobody's of this pair.
            Err(e) => {
                unread |= !gone(&e) && e.kind() != std::io::ErrorKind::InvalidData;
                continue;
            }
        }
        let mut k = Kept { side: at.side, stamp: e.name.clone(), folder: at.checked.shown().join(&base).join(&e.name), files: 0, bytes: 0, online: 0, links: 0 };
        let mut stack = vec![String::new()];
        while let Some(rel) = stack.pop() {
            if bounds.check(&rel).is_err() {
                break;
            }
            let full = if rel.is_empty() { format!("{base}\\{}", e.name) } else { format!("{base}\\{}\\{rel}", e.name) };
            let items = match crate::held::look_in(at.checked.as_path(), &full).and_then(|h| h.list()) {
                Ok(v) => v,
                Err(e) => {
                    unread |= !gone(&e);
                    continue;
                }
            };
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
    if unread { "unreadable" } else { "ok" }
}

// ---------- plans: saved under an id, bound row for row ----------

/// A plan as `plan` saved it in VibeSync's own plans folder. Nothing in it is trusted by `apply`:
/// the pair is read from pairs.json again and must still be this one, the plan is made again and
/// must be this one row for row (`digest`), every rule is judged again, and the sides must be the
/// same folders on the same volumes. What it gives apply is only what the caller chose (the
/// compare, `--conflicts`, `--set`) and, for a content compare, the verdicts (which stand only
/// while every row's facts are the plan's).
#[derive(Serialize, Deserialize)]
struct PlanFile {
    app: String,
    format: u32,
    /// The build that made it: a plan of another build is not applied (its rows' words may differ).
    version: String,
    id: String,
    made_ms: i64,
    pair: Pair,
    compare: Compare,
    conflicts: Option<String>,
    sets: Vec<(String, String)>,
    /// Each side's volume (full serial) and folder (file id, hex), as the plan saw them.
    sides: Vec<SavedSide>,
    rows_total: u64,
    /// SHA-256 (hex) over the plan's header line and every row's line (`bind`).
    digest: String,
    /// The lines of the rows that change something (at most `WORK_SAVED`), for apply's list of rows
    /// that differ.
    work: Vec<String>,
    work_total: u64,
    verdicts: Vec<Verdict>,
    /// `--sync-anyway`: the safety stop's numbers the caller passed (None: it was not given).
    anyway: Option<HoldBound>,
    /// `--entries`: apply plans again within the same bound.
    entries: u64,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
struct SavedSide {
    volume: Option<u64>,
    folder: Option<String>,
}

/// 2: `anyway` and `entries` (2026-11-25).
const PLAN_FORMAT: u32 = 2;

fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

fn saved_side(v: &Vol) -> SavedSide {
    SavedSide { volume: v.root.map(|r| r.0).or(v.serial.map(u64::from)), folder: v.root.map(|r| hex(&r.1)) }
}

/// `<ms since 1970, 15 digits>-<process id, 5 digits>`: digits and one dash (checked before an id
/// goes near the file system).
fn is_plan_id(s: &str) -> bool {
    let b = s.as_bytes();
    b.len() == 21 && b[15] == b'-' && b.iter().enumerate().all(|(i, c)| i == 15 || c.is_ascii_digit())
}

fn plan_time(id: &str) -> Option<i64> {
    id.get(..15)?.parse().ok()
}

/// A plan id's own file, mark or lock (`<id>.json`, `<id>.applied`, `<id>.lock`): its id.
fn plan_file_id(name: &str) -> Option<&str> {
    name.strip_suffix(".json").or_else(|| name.strip_suffix(".applied")).or_else(|| name.strip_suffix(".lock")).filter(|id| is_plan_id(id))
}

/// SHA-256 by BCrypt (no crate): the plan's digest.
struct Digest(windows_sys::Win32::Security::Cryptography::BCRYPT_HASH_HANDLE);

impl Digest {
    fn new() -> Option<Digest> {
        use windows_sys::Win32::Security::Cryptography::{BCRYPT_SHA256_ALG_HANDLE, BCryptCreateHash};
        let mut h = std::ptr::null_mut();
        // SAFETY: an out pointer for the handle; BCrypt allocates the hash object itself.
        let st = unsafe { BCryptCreateHash(BCRYPT_SHA256_ALG_HANDLE, &mut h, std::ptr::null_mut(), 0, std::ptr::null(), 0, 0) };
        (st >= 0 && !h.is_null()).then_some(Digest(h))
    }

    fn add(&mut self, data: &[u8]) -> bool {
        use windows_sys::Win32::Security::Cryptography::BCryptHashData;
        data.chunks(1 << 20).all(|c| {
            // SAFETY: a live hash handle and a buffer of the length given.
            unsafe { BCryptHashData(self.0, c.as_ptr(), c.len() as u32, 0) >= 0 }
        })
    }

    fn hex(self) -> Option<String> {
        use windows_sys::Win32::Security::Cryptography::BCryptFinishHash;
        let mut out = [0u8; 32];
        // SAFETY: a live hash handle and a 32-byte buffer, SHA-256's size.
        let ok = unsafe { BCryptFinishHash(self.0, out.as_mut_ptr(), 32, 0) } >= 0;
        ok.then(|| hex(&out))
    }
}

impl Drop for Digest {
    fn drop(&mut self) {
        // SAFETY: the handle made in `new`, destroyed once.
        unsafe { windows_sys::Win32::Security::Cryptography::BCryptDestroyHash(self.0) };
    }
}

/// One side of a row as the plan binds it: its kind, size, modified time and file id. A folder by
/// its kind and id only: NTFS updates a folder's time in its parent's listing late (after its last
/// entry was made), and the engine never judges a folder by its time or size (it checks only that
/// it is still a folder, `run::same_now`).
fn ent_line(e: Option<Ent>) -> serde_json::Value {
    match e {
        None => serde_json::Value::Null,
        Some(e) if e.kind == Kind::Dir => serde_json::json!([kind_word(e.kind), e.id]),
        Some(e) => serde_json::json!([kind_word(e.kind), e.size, e.mtime, e.id]),
    }
}

/// A row as the plan binds it: its path, whether a folder, its shape and reason, the action
/// proposed, chosen and in effect, whether a conflict, a letter-case fix, both sides' kind, size,
/// modified time and file id, a move's other place, the right's own name, the planner's note,
/// whether it keeps what is below it and has an old record. A JSON array: no name can break it.
fn row_line(plan: &Plan, i: usize) -> String {
    let r = &plan.rows[i];
    serde_json::json!([
        plan.rel(i),
        r.dir,
        format!("{:?}", r.shape),
        why_word(r.why),
        action_word(r.proposed),
        action_word(r.effective),
        r.chosen.map(action_word),
        r.conflict,
        r.case_fix.map(side_word),
        ent_line(r.l),
        ent_line(r.r),
        plan.partner.get(&(i as u32)).map(|&j| plan.rel(j as usize)),
        plan.other_names.get(&(i as u32)).map(|n| n.to_string()),
        plan.notes.get(&(i as u32)),
        r.keep_below,
        r.rec != state::NONE,
    ])
    .to_string()
}

/// The plan's own line: its mode and compare, whether made against a state, the temp leftovers
/// it sets aside, both sides' counts, and how many rows.
fn header_line(plan: &Plan) -> String {
    let mut temps: Vec<String> = plan.temps.iter().map(|(sd, rel)| format!("{}:{rel}", side_word(*sd))).collect();
    temps.sort();
    serde_json::json!([mode_word(plan.mode), compare_word(plan.compare), plan.stateful, temps, plan.left_files, plan.left_bytes, plan.right_files, plan.right_bytes, plan.rows.len()]).to_string()
}

/// A row that changes something (or is left alone): every row but the same ones.
fn is_work(plan: &Plan, i: usize) -> bool {
    let r = &plan.rows[i];
    !(r.effective == Action::Same && r.case_fix.is_none() && r.shape != Shape::Special)
}

/// What binds a plan: the digest of its header and all its rows, and the lines of its rows that
/// change something (every one; the caller keeps at most `WORK_SAVED`).
fn bind(plan: &Plan) -> Option<(String, Vec<String>)> {
    let mut d = Digest::new()?;
    let mut work = Vec::new();
    let mut ok = d.add(header_line(plan).as_bytes()) && d.add(b"\n");
    for i in 0..plan.rows.len() {
        let line = row_line(plan, i);
        ok &= d.add(line.as_bytes()) && d.add(b"\n");
        if is_work(plan, i) {
            work.push(line);
        }
    }
    if !ok {
        return None;
    }
    Some((d.hex()?, work))
}

/// VibeSync's own plans folder, held as itself (`own_folder` on the data folder ITSELF, `plans` as
/// its part: no link from the data folder down). None: there is none yet (and `make` is false).
fn plans_folder(s: &Services, make: bool) -> Result<Option<guard::OwnFolder>, Failure> {
    if make {
        s.ready()?;
    }
    match guard::own_folder(&s.paths.local_data, &["plans"], make) {
        Ok(f) => Ok(Some(f)),
        Err(guard::WalkRefusal::Missing { .. }) if !make => Ok(None),
        Err(guard::WalkRefusal::Missing { .. }) => Err(Failure::new("io", "VibeSync's plans folder could not be made, so nothing was done.").with_path(&s.paths.local_data.join("plans"))),
        Err(guard::WalkRefusal::Os(c)) => Err(Failure::new("io", "VibeSync's plans folder could not be opened, so nothing was done.").with_detail(core::os_words(&std::io::Error::from_raw_os_error(c as i32))).with_path(&s.paths.local_data.join("plans"))),
        Err(w) => Err(Failure::refused("VibeSync's plans folder is not a plain folder of its own on this PC, so nothing was done.", w.word()).with_path(&s.paths.local_data.join("plans"))),
    }
}

fn at_words(e: &AtError) -> String {
    match e {
        AtError::Io(e) => core::os_words(e),
        e => e.word().to_string(),
    }
}

/// Plans, their marks and locks made more than `PLAN_DAYS` ago go (by the time in their id; a lock
/// still held stays), and a writer's temporary file a killed process left (`~<12 hex>.tmp`) once a
/// day old: through the folder held as itself (`OwnFolder::prune`, each file judged by its own
/// handle; a link, a folder or anything else is left alone).
fn prune_plans(plans: &guard::OwnFolder, now_ms: i64) {
    let cutoff = now_ms - PLAN_DAYS as i64 * 86_400_000;
    let old = |n: &OsStr| n.to_str().and_then(plan_file_id).and_then(plan_time).is_some_and(|ms| ms < cutoff);
    let _ = plans.prune(&old, Duration::ZERO);
    let temp = |n: &OsStr| n.to_str().is_some_and(|s| s.len() == 17 && s.starts_with('~') && s.ends_with(".tmp") && s[1..13].bytes().all(|b| b.is_ascii_hexdigit()));
    let _ = plans.prune(&temp, Duration::from_secs(86_400));
}

/// A ready plan saved: its id and when apply stops taking it (unix seconds). Written new, never
/// replacing (`OwnFolder::write`: a temporary file by the held folder's handle, renamed by it).
/// None: the plan file would be larger than apply reads (`plan_cap`), so nothing is saved.
fn save_plan(m: &Built, q: &PlanLine, vols: &[Vol; 2], s: &Services) -> Result<Option<(String, i64)>, Failure> {
    let plans = plans_folder(s, true)?.ok_or_else(|| Failure::new("io", "VibeSync's plans folder could not be made, so nothing was done."))?;
    let now = (s.now_ms)();
    prune_plans(&plans, now);
    let unsaved = |d: String| Failure::new("io", "The plan could not be saved, so it has no plan_id; nothing was changed.").with_detail(d);
    let (digest, mut work) = bind(&m.plan).ok_or_else(|| unsaved("SHA-256 is not available".into()))?;
    let work_total = work.len() as u64;
    work.truncate(WORK_SAVED);
    let mut made = now;
    for _ in 0..50 {
        let id = format!("{:015}-{:05}", made.max(0), std::process::id() % 100_000);
        let pf = PlanFile {
            app: APP.name.to_string(),
            format: PLAN_FORMAT,
            version: crate::VERSION.to_string(),
            id: id.clone(),
            made_ms: made,
            pair: m.p.clone(),
            compare: m.compare,
            conflicts: q.conflicts.map(|c| c.word().to_string()),
            sets: q.sets.iter().map(|(p, a)| (p.clone(), action_word(*a).to_string())).collect(),
            sides: vols.iter().map(saved_side).collect(),
            rows_total: m.plan.rows.len() as u64,
            digest: digest.clone(),
            work: work.clone(),
            work_total,
            verdicts: if m.compare == Compare::Content { m.verdicts.clone() } else { Vec::new() },
            anyway: if q.sync_anyway { Some(hold_bound(m).unwrap_or_default()) } else { None },
            entries: q.entries,
        };
        let body = serde_json::to_vec(&pf).map_err(|e| unsaved(e.to_string()))?;
        if body.len() as u64 > s.plan_cap {
            return Ok(None);
        }
        match plans.write(&format!("{id}.json"), &body, false) {
            Ok(()) => return Ok(Some((id, made / 1000 + PLAN_DAYS as i64 * 86_400))),
            Err(AtError::Exists) => made += 1,
            Err(e) => return Err(unsaved(at_words(&e))),
        }
    }
    Err(unsaved("no free plan id".into()))
}

fn no_plan(id: &str) -> Failure {
    Failure::new("not_found", "There is no plan with that id: it was never made ready, or it is more than 30 days old.").with_value(OsStr::new(id))
}

/// The plan file of `id`, read as itself through the held plans folder (capped), parsed and judged:
/// this app's, this build's, its own id, a pair id of the app's shape, choices this command line
/// takes. Anything else is damaged (never applied).
fn load_plan(plans: &guard::OwnFolder, id: &str, s: &Services) -> Result<PlanFile, Failure> {
    if plan_time(id).is_none_or(|ms| ms < (s.now_ms)() - PLAN_DAYS as i64 * 86_400_000) {
        return Err(no_plan(id));
    }
    let bytes = match plans.read_capped(&format!("{id}.json"), s.plan_cap) {
        Ok(b) => b,
        Err(ReadRefusal::Missing) => return Err(no_plan(id)),
        Err(ReadRefusal::Io(e)) => return Err(Failure::new("io", "The plan could not be read, so nothing was synced.").with_detail(core::os_words(&e))),
        Err(r) => return Err(Failure::refused("The plan file is not a regular file VibeSync can read, so nothing was synced.", r.word())),
    };
    let damaged = || Failure::refused("That plan is damaged, changed by hand or made by another VibeSync build, so nothing was synced; make a new plan.", "plan_damaged");
    let pf: PlanFile = serde_json::from_slice(&bytes).map_err(|_| damaged())?;
    let sound = pf.app == APP.name
        && pf.format == PLAN_FORMAT
        && pf.version == crate::VERSION
        && pf.id == id
        && pair::valid_id(&pf.pair.id)
        && pf.sides.len() == 2
        && pf.digest.len() == 64
        && pf.conflicts.as_deref().is_none_or(|c| CONFLICT_WORDS.contains(&c))
        && pf.sets.len() <= 1000
        && pf.sets.iter().all(|(p, a)| set_path(p).as_deref() == Some(p.as_str()) && action_of(a).is_some())
        && (1000..=ENTRIES_MAX).contains(&pf.entries);
    if !sound {
        return Err(damaged());
    }
    Ok(pf)
}

// ---------- an apply's record (the plan's mark) ----------

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
struct Counts {
    copied_right: u64,
    copied_left: u64,
    removed_left: u64,
    removed_right: u64,
    moved: u64,
    folders_made: u64,
    folders_removed: u64,
    bytes: u64,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
struct RowCounts {
    done: u64,
    failed: u64,
    changed: u64,
    left_alone: u64,
    not_reached: u64,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
struct RecordRow {
    path: String,
    lossy: bool,
    action: String,
    result: String,
    why: Option<String>,
}

/// A plan's mark, `<id>.applied`: the apply's record and the plan's "applied once". `claimed` while
/// apply checks (nothing changed yet), `started` with its owner (this process) on the disk BEFORE
/// the engine runs, then `done` with what came of it, or `refused` when the sync did not start
/// (nothing changed: the plan may be applied again). A `started` mark whose owner is gone is
/// settled as `interrupted` (`settle_orphans`).
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
struct Mark {
    state: String,
    plan: String,
    pair_id: String,
    pair_name: String,
    mode: String,
    owner_pid: Option<u32>,
    owner_started: Option<i64>,
    started_ms: Option<i64>,
    ended_ms: Option<i64>,
    generation_before: Option<u64>,
    marker_gens_before: [Option<u64>; 2],
    outcome: Option<String>,
    counts: Option<Counts>,
    rows: Option<RowCounts>,
    items: Vec<RecordRow>,
    items_total: u64,
    versions: Vec<(String, String)>,
    warnings: Vec<String>,
    state_saved: Option<bool>,
    stopped: Option<String>,
    error_code: Option<String>,
    error_state: Option<String>,
    began: Option<String>,
}

/// The plan's claim while one apply runs it: the plan's lock (`<id>.lock`, the plans folder's lock
/// file: held with no sharing, deleted when the handle closes, however the process ends), the
/// plans folder held, and its mark. A claim that ends before the sync began removes its mark
/// (`keep` false), so the plan stays applicable.
struct Claim {
    _lock: guard::Lock,
    plans: guard::OwnFolder,
    id: String,
    keep: bool,
}

impl Claim {
    fn mark_name(&self) -> String {
        format!("{}.applied", self.id)
    }

    /// The mark written whole (replacing), by the held folder's writer.
    fn write(&self, m: &Mark) -> Result<(), AtError> {
        let body = serde_json::to_vec_pretty(m).unwrap_or_default();
        self.plans.write(&self.mark_name(), &body, true)
    }
}

impl Drop for Claim {
    fn drop(&mut self) {
        if !self.keep {
            let _ = guard::delete_at(self.plans.held(), OsStr::new(&self.mark_name()));
        }
    }
}

/// A mark read (capped, as itself): None when there is none; a mark that cannot be read or parsed
/// counts as applied (`done`).
fn read_mark(plans: &guard::OwnFolder, id: &str) -> Option<Mark> {
    match plans.read_capped(&format!("{id}.applied"), MARK_CAP) {
        Err(ReadRefusal::Missing) => None,
        Ok(b) => Some(serde_json::from_slice::<Mark>(&b).unwrap_or_else(|_| Mark { state: "done".into(), ..Mark::default() })),
        Err(_) => Some(Mark { state: "done".into(), ..Mark::default() }),
    }
}

/// The claim on plan `id`: its lock (busy while another apply holds it), then its mark: none, a
/// `refused` one (that sync never started) or a `claimed` one left by a process that died while
/// checking (nothing changed) may be claimed; `started` (with the lock taken here, its apply is not
/// running: interrupted), `done`, `interrupted` and an unreadable one mean the plan was applied.
fn take_claim(plans: guard::OwnFolder, id: &str) -> Result<Claim, Failure> {
    let plan_lock = match plans.lock(&format!("{id}.lock")) {
        Ok(l) => l,
        Err(AtError::Busy) => return Err(Failure::new("busy", "Another apply of this plan is running, so nothing was synced.").with_state("running")),
        Err(e @ AtError::Io(_)) => return Err(Failure::new("io", "The plan could not be marked as applied, so nothing was synced.").with_detail(at_words(&e))),
        Err(e) => return Err(Failure::refused("Something VibeSync did not make (a link, a folder or a hard link) is where this plan's lock file goes, so nothing was synced.", e.word())),
    };
    let fresh = match read_mark(&plans, id) {
        None => true,
        Some(m) if m.state == "refused" || m.state == "claimed" => false,
        Some(m) if m.state == "started" || m.state == "interrupted" => {
            return Err(Failure::refused("This plan's apply was interrupted (its process ended; history says whether its sync had begun, maybe not at all), and a plan is applied once, so nothing was synced; make a new plan.", "interrupted"));
        }
        Some(_) => return Err(Failure::refused("This plan was applied already (a plan is applied once, history has its record), so nothing was synced; make a new plan.", "done")),
    };
    let c = Claim { _lock: plan_lock, plans, id: id.to_string(), keep: false };
    let body = serde_json::to_vec_pretty(&Mark { state: "claimed".into(), plan: id.to_string(), ..Mark::default() }).unwrap_or_default();
    match c.plans.write(&c.mark_name(), &body, !fresh) {
        Ok(()) => Ok(c),
        Err(AtError::Exists) => Err(Failure::new("busy", "Another apply of this plan is running, so nothing was synced.").with_state("running")),
        Err(e) => Err(Failure::new("io", "The plan could not be marked as applied, so nothing was synced.").with_detail(at_words(&e))),
    }
}

// ---------- apply ----------

/// What a background apply (`start apply`) hears while the sync runs: the live numbers (about
/// every 100 ms; its run file is saved from them) and whether a stop was asked. Plain `apply`
/// hears nothing. Both are called from the apply's watcher thread.
pub struct Hooks<'h> {
    progress: Option<&'h (dyn Fn(&run::Live) + Sync)>,
    stop: Option<&'h (dyn Fn() -> bool + Sync)>,
}

impl Hooks<'_> {
    fn none() -> Hooks<'static> {
        Hooks { progress: None, stop: None }
    }
}

/// The pair as saved now is still the pair the plan was made of: the same folders (as saved), mode,
/// compare method, exclusions and old-version days (its name and "compare when opened" aside).
fn same_pair(now: &Pair, then: &Pair) -> bool {
    now.id == then.id && now.left == then.left && now.right == then.right && now.same_sync_settings(then)
}

/// A folder's identity: its volume's full serial and 128-bit file id.
type Id = (u64, [u8; 16]);

/// A side of the pair held for an apply (`hold_side`): its own folder, and for a side the sync writes
/// its `.vibesync` folder, each opened as itself (never a link's target) and held with reading and
/// writing shared but NEVER deleting until the apply ends. A held folder cannot be renamed, moved or
/// removed (that needs delete access, which the hold does not share), nor any folder above it
/// (NTFS refuses to rename a folder with a handle open below it); and a side folder that holds a
/// folder cannot be turned into a junction in place (only an empty folder can: measured, FSCTL on a
/// handle with attribute access alone, which no sharing blocks, is refused 145 on a folder that is
/// not empty), so the side the sync writes always holds its held `.vibesync` (made here when it
/// is not there yet, hidden as the engine makes it; removed again, when it is still empty, if the
/// sync then does not start). The engine's own opens of these folders ask for reading (and its
/// renames into them for writing), with every sharing they need: they are not in the hold's way.
/// A side on a network share or a mapped drive is held by the engine's `held::keep` instead: every
/// folder from the share's root down, the same sharing (the server keeps them in place).
struct SideHold {
    /// The side's folder as the engine opens it: by its saved path.
    saved: PathBuf,
    /// The walked path (the names the volume stores; a share's side: its checked path).
    walked: PathBuf,
    /// The hold itself on a local disk (kept, never read).
    _root: Option<std::fs::File>,
    /// Its volume's full serial and file id; None only on a share whose server gives none.
    ident: Option<Id>,
    store: Option<std::fs::File>,
    store_ident: Option<Id>,
    /// A side on a share or a mapped drive: the engine's hold from its root down.
    kept: Option<crate::held::Kept>,
    /// `.vibesync` was made by this apply.
    made_store: bool,
}

const FILE_LIST_DIRECTORY: u32 = 0x0001;
const FILE_READ_ATTRIBUTES: u32 = 0x0080;
const FILE_WRITE_ATTRIBUTES: u32 = 0x0100;
const FILE_DELETE: u32 = 0x0001_0000;
const FILE_SYNCHRONIZE: u32 = 0x0010_0000;
const ATTRIBUTE_HIDDEN: u32 = 0x2;
const ATTRIBUTE_REPARSE: u32 = 0x400;
const ATTRIBUTE_DIRECTORY: u32 = 0x10;

/// A folder opened as itself (FILE_FLAG_OPEN_REPARSE_POINT: a link at the last part is the link,
/// never its target) with `access` and `share`; None when it cannot be.
fn open_folder(path: &Path, access: u32, share: u32) -> Option<std::fs::File> {
    use std::os::windows::ffi::OsStrExt;
    use std::os::windows::io::FromRawHandle;
    use windows_sys::Win32::Foundation::INVALID_HANDLE_VALUE;
    use windows_sys::Win32::Storage::FileSystem::{CreateFileW, FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT, OPEN_EXISTING};
    let w: Vec<u16> = crate::scan::long(path).as_os_str().encode_wide().chain([0]).collect();
    // SAFETY: a NUL-ended path; the handle is owned by the File made from it.
    let h = unsafe { CreateFileW(w.as_ptr(), access | FILE_SYNCHRONIZE, share, std::ptr::null(), OPEN_EXISTING, FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT, std::ptr::null_mut()) };
    // SAFETY: a handle CreateFileW just opened.
    (h != INVALID_HANDLE_VALUE).then(|| unsafe { std::fs::File::from_raw_handle(h as _) })
}

/// A handle is a plain folder (no reparse point).
fn plain_folder(f: &std::fs::File) -> bool {
    use std::os::windows::fs::MetadataExt;
    f.metadata().is_ok_and(|m| m.file_attributes() & ATTRIBUTE_DIRECTORY != 0 && m.file_attributes() & ATTRIBUTE_REPARSE == 0)
}

/// A held handle's identity, and that it is a plain folder (no reparse point).
fn folder_ident(f: &std::fs::File) -> Option<Id> {
    use std::os::windows::io::AsRawHandle;
    plain_folder(f).then_some(())?;
    handle_ident(f.as_raw_handle() as _)
}

/// The side's folder by its saved path (the last part looked at as itself): still a plain folder,
/// with the identity the hold has (None == None only on a share whose server gives no file id).
fn root_still(saved: &Path, ident: Option<Id>) -> bool {
    use std::os::windows::io::AsRawHandle;
    open_folder(saved, FILE_READ_ATTRIBUTES, 7).is_some_and(|f| plain_folder(&f) && handle_ident(f.as_raw_handle() as _) == ident)
}

/// The side's folder as the engine will open it next (its saved path, the last part looked at as
/// itself): still the held folder, and still no link. Asked before the sync and before every step.
fn side_still(h: &SideHold) -> bool {
    root_still(&h.saved, h.ident)
}

/// The held `.vibesync` made hidden, as the engine makes it (`versions::hide_store`).
fn hide_folder(f: &std::fs::File) {
    use std::os::windows::fs::MetadataExt;
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Storage::FileSystem::{FILE_BASIC_INFO, FileBasicInfo, SetFileInformationByHandle};
    let Ok(a) = f.metadata().map(|m| m.file_attributes()) else { return };
    if a & ATTRIBUTE_HIDDEN != 0 {
        return;
    }
    // Times 0: left as they are.
    let info = FILE_BASIC_INFO { FileAttributes: (a | ATTRIBUTE_HIDDEN) & 0x31a7, ..Default::default() };
    // SAFETY: a live handle with attribute writing and a struct of the size given.
    unsafe { SetFileInformationByHandle(f.as_raw_handle() as _, FileBasicInfo, (&info as *const FILE_BASIC_INFO).cast(), std::mem::size_of_val(&info) as u32) };
}

impl SideHold {
    /// A `.vibesync` this apply made, removed again when it is still the folder made and empty (the
    /// sync did not start); the hold is let go first.
    fn unmake_store(&mut self) {
        use std::os::windows::io::AsRawHandle;
        use windows_sys::Win32::Storage::FileSystem::{FILE_DISPOSITION_INFO, SetFileInformationByHandle};
        if !std::mem::take(&mut self.made_store) {
            return;
        }
        if let Some(k) = &mut self.kept {
            k.unmake();
            return;
        }
        self.store = None;
        let Some(f) = open_folder(&self.walked.join(plan::STORE_DIR), FILE_DELETE | FILE_READ_ATTRIBUTES, 7) else { return };
        if self.store_ident.is_none() || folder_ident(&f) != self.store_ident {
            return;
        }
        let d = FILE_DISPOSITION_INFO { DeleteFile: 1 };
        // SAFETY: a handle opened with delete access, a struct of the size given (a folder that is
        // not empty is refused by Windows and stays).
        unsafe { SetFileInformationByHandle(f.as_raw_handle() as _, 4, (&d as *const FILE_DISPOSITION_INFO).cast(), std::mem::size_of_val(&d) as u32) };
    }
}

impl Drop for SideHold {
    fn drop(&mut self) {
        self.unmake_store();
    }
}

/// A saved side on a network share or a mapped drive: its root (`\\server\share\`, `Z:\`) and the
/// rest of its path below it (names joined by `\`, "" for the root itself). A share's server is one
/// the saved pairs name (`side_text` judged it); a drive letter counts when Windows says it is a
/// network drive. None: a side on this PC's own disks.
fn net_root(saved: &Path, s: &Services) -> Option<(PathBuf, String)> {
    let t = saved.to_string_lossy();
    let parts: Vec<&str>;
    let root;
    if guard::server_of(&t).is_some() {
        let all: Vec<&str> = t.trim_start_matches('\\').split('\\').filter(|x| !x.is_empty()).collect();
        if all.len() < 2 {
            return None;
        }
        root = PathBuf::from(format!(r"\\{}\{}\", all[0], all[1]));
        parts = all[2..].to_vec();
    } else {
        let b = t.as_bytes();
        if !(b.len() >= 2 && b[0].is_ascii_alphabetic() && b[1] == b':' && (s.remote)(b[0].to_ascii_uppercase())) {
            return None;
        }
        root = PathBuf::from(format!("{}:\\", char::from(b[0].to_ascii_uppercase())));
        parts = t[2..].split('\\').filter(|x| !x.is_empty()).collect();
    }
    Some((root, parts.join("\\")))
}

/// A side's folder walked from its drive down by the guard (no link of any kind followed), then held
/// (`SideHold`): opened again as itself, proved the folder the walk reached and the folder the engine
/// opens by its saved path, and kept with no delete sharing; for a side the sync writes (`writes`),
/// its `.vibesync` too (made where missing; a link or a file there is `versions_blocked`). A side on
/// a share or a mapped drive the person saved: `hold_net_side`.
fn hold_side(p: &Pair, side: Side, writes: bool, places: &Saved, s: &Services) -> Result<SideHold, Failure> {
    let at = side_text(p, side, places, s)?;
    if let Some((root, rel)) = net_root(p.root(side), s) {
        return hold_net_side(p, side, writes, &at, &root, &rel);
    }
    let walked = walk_side(p, side, places, s)?;
    let w = side_word(side);
    let changed = || side_failure(Failure::new("changed", format!("The saved {w} folder is not the folder its path leads to now, so nothing was synced.")).with_state("side_changed"), &at);
    let walk_id = walked.folder().and_then(|h| handle_ident(std::os::windows::io::AsRawHandle::as_raw_handle(h) as _));
    // The walk's handle keeps every folder on the way where it is while the hold is opened.
    let root = open_folder(walked.as_path(), FILE_LIST_DIRECTORY | FILE_READ_ATTRIBUTES, 3).ok_or_else(changed)?;
    let ident = folder_ident(&root).filter(|i| Some(*i) == walk_id).ok_or_else(changed)?;
    // The short form where the file system has no 128-bit id (FAT, exFAT), as `handle_ident` gives it.
    let engine = crate::copy::identity(&crate::scan::long(p.root(side))).ok().map(|i| (i.volume, i.file));
    if engine != Some(ident) {
        return Err(changed());
    }
    let mut h = SideHold { saved: p.root(side).to_path_buf(), walked: walked.as_path().to_path_buf(), _root: Some(root), ident: Some(ident), store: None, store_ident: None, kept: None, made_store: false };
    if writes {
        let blocked = || side_failure(Failure::refused(format!("A link or a file is where VibeSync keeps its markers and old versions in the {w} folder (.vibesync), so nothing was synced."), "versions_blocked"), &at);
        let held = walked.folder().ok_or_else(changed)?;
        let name = OsStr::new(plan::STORE_DIR);
        let made = match guard::stat_at(held, name) {
            Ok(e) if e.is_folder() => None,
            Ok(_) => return Err(blocked()),
            Err(AtError::Missing) => Some(guard::create_dir_at(held, name).map_err(|e| side_failure(Failure::new("io", format!("The {w} folder cannot be written to, so nothing was synced.")).with_state("cannot_write").with_detail(at_words(&e)), &at))?),
            Err(AtError::Link | AtError::NotAFolder) => return Err(blocked()),
            Err(e) => return Err(side_failure(Failure::new("io", format!("The {w} folder could not be looked at, so nothing was synced.")).with_detail(at_words(&e)), &at)),
        };
        let store = open_folder(&h.walked.join(plan::STORE_DIR), FILE_LIST_DIRECTORY | FILE_READ_ATTRIBUTES | FILE_WRITE_ATTRIBUTES, 3).ok_or_else(blocked)?;
        let sid = folder_ident(&store).ok_or_else(blocked)?;
        if let Some(m) = &made {
            if m.stat().ok().map(|e| e.id) != Some(sid.1) {
                return Err(changed());
            }
            hide_folder(&store);
            h.made_store = true;
        }
        drop(made);
        h.store = Some(store);
        h.store_ident = Some(sid);
    }
    Ok(h)
}

/// A side on a network share or a mapped drive the person saved, held for the apply by the engine's
/// own walk (`held::keep`: every folder from the root down opened relative to the one above it, as
/// itself, a link at any level refused, held without delete sharing; its `.vibesync` made and held
/// for a side the sync writes). Its identity: the file id of the held folder, which must be the one
/// the engine opens by the saved path; a server that gives no file id (some NAS) has the side
/// proved by its being that plain folder still, the holds keeping every folder on the way in place.
fn hold_net_side(p: &Pair, side: Side, writes: bool, at: &SideAt, root: &Path, rel: &str) -> Result<SideHold, Failure> {
    use std::os::windows::io::AsRawHandle;
    let w = side_word(side);
    let changed = || side_failure(Failure::new("changed", format!("The saved {w} folder is not the folder its path leads to now, so nothing was synced.")).with_state("side_changed"), at);
    let kept = match crate::held::keep(root, rel, writes) {
        Ok(k) => k,
        Err(e) if crate::held::refused(&e) && writes && crate::held::keep(root, rel, false).is_ok() => {
            return Err(side_failure(Failure::refused(format!("A link or a file is where VibeSync keeps its markers and old versions in the {w} folder (.vibesync), so nothing was synced."), "versions_blocked"), at));
        }
        Err(e) if crate::held::refused(&e) => return Err(side_failure(Failure::refused(format!("The saved {w} folder's path goes through a link (a symbolic link, junction or mount point), which VibeSync's command line does not follow, so nothing was synced."), "side_link"), at)),
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => return Err(side_failure(Failure::refused(format!("A link or a file is where VibeSync keeps its markers and old versions in the {w} folder (.vibesync), so nothing was synced."), "versions_blocked"), at)),
        Err(e) if e.raw_os_error().is_some_and(|c| NOT_CONNECTED.contains(&c)) && !crate::scan::is_dir(root) => {
            return Err(side_failure(Failure::new("not_found", format!("The drive or network share of the saved {w} folder is not connected, so nothing was synced.")).with_state("not_connected"), at));
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound || matches!(e.raw_os_error(), Some(2 | 3)) => {
            return Err(side_failure(Failure::new("not_found", format!("The saved {w} folder is not there (moved or deleted?), so nothing was synced.")).with_state("side_missing"), at));
        }
        Err(e) if e.raw_os_error() == Some(267) => return Err(side_failure(core::path_refusal(&APP, &format!("saved {w} folder"), &at.saved, guard::Refusal::NotAFolder), at)),
        Err(e) => return Err(side_failure(Failure::new("io", format!("The saved {w} folder could not be held, so nothing was synced.")).with_state("side_unreadable").with_detail(core::os_words(&e)), at)),
    };
    let folder = kept.folder().map_err(|_| changed())?;
    if !plain_folder(folder) {
        return Err(changed());
    }
    let ident = handle_ident(folder.as_raw_handle() as _);
    // The engine's own open by the saved path must reach the held folder.
    if !root_still(p.root(side), ident) {
        return Err(changed());
    }
    let store_ident = kept.store().and_then(folder_ident);
    let made_store = kept.made();
    Ok(SideHold { saved: p.root(side).to_path_buf(), walked: at.checked.as_path().to_path_buf(), _root: None, ident, store: None, store_ident, kept: Some(kept), made_store })
}

/// A side's folder walked from its drive down by the guard (no link of any kind followed; a share
/// reached any other way than as the side's own saved share or mapped drive refused: `network`);
/// its last folder held by the walk. Its identity as the walk's handle says,
/// and as the engine will open it (by its saved path: `copy::identity`): they must be one folder.
fn walk_side(p: &Pair, side: Side, places: &Saved, s: &Services) -> Result<guard::Walked, Failure> {
    let at = side_text(p, side, places, s)?;
    let w = side_word(side);
    let fail = |f: Failure| side_failure(f, &at);
    let walked = match guard::walk(&at.checked, guard::WalkRules { junctions: false, placeholder_folders: false }) {
        Ok(wk) if wk.is_folder() => wk,
        Ok(_) | Err(guard::WalkRefusal::NotAFolder) => return Err(fail(core::path_refusal(&APP, &format!("saved {w} folder"), &at.saved, guard::Refusal::NotAFolder))),
        Err(guard::WalkRefusal::Link) => return Err(fail(Failure::refused(format!("The saved {w} folder's path goes through a link (a symbolic link, junction or mount point), which VibeSync's command line does not follow, so nothing was synced."), "side_link"))),
        Err(guard::WalkRefusal::Missing { at: 0 }) => return Err(fail(Failure::new("not_found", format!("The drive of the saved {w} folder is not connected, so nothing was synced.")).with_state("not_connected"))),
        Err(guard::WalkRefusal::Missing { .. }) => return Err(fail(Failure::new("not_found", format!("The saved {w} folder is not there (moved or deleted?), so nothing was synced.")).with_state("side_missing"))),
        Err(guard::WalkRefusal::Changed) => return Err(fail(Failure::new("changed", format!("The saved {w} folder changed while it was looked at, so nothing was synced.")).with_state("side_changed"))),
        Err(guard::WalkRefusal::Os(c)) => return Err(fail(Failure::refused(format!("The saved {w} folder's path could not be looked at, so nothing was synced."), "unknown_folder").with_detail(core::os_words(&std::io::Error::from_raw_os_error(c as i32))))),
        Err(r) => return Err(fail(Failure::refused(format!("The saved {w} folder is not a plain folder VibeSync's command line can hold, so nothing was synced."), r.word()))),
    };
    let held = walked.folder().and_then(|h| handle_ident(std::os::windows::io::AsRawHandle::as_raw_handle(h) as _));
    // The short form where the file system has no 128-bit id (FAT, exFAT), as `handle_ident` gives it.
    let engine = crate::copy::identity(&crate::scan::long(p.root(side))).ok().map(|i| (i.volume, i.file));
    if held.is_none() || held != engine {
        return Err(fail(Failure::new("changed", format!("The saved {w} folder is not the folder its path leads to now, so nothing was synced.")).with_state("side_changed")));
    }
    Ok(walked)
}

/// The pair's own data folder (its state, last result and lock) held as itself, made where missing
/// (as the window's sync makes it), no link of any kind in it.
fn hold_data(id: &str, s: &Services) -> Result<guard::OwnFolder, Failure> {
    let path = pair::pair_dir(&s.paths.local_data, id);
    s.ready()?;
    let f = match guard::own_folder(&s.paths.local_data, &["pairs", id], true) {
        Ok(f) => f,
        Err(guard::WalkRefusal::Link) => return Err(Failure::refused("The pair's own data folder leads elsewhere through a link, so nothing was synced.", "data_link").with_path(&path)),
        Err(guard::WalkRefusal::Os(c)) => return Err(Failure::new("io", "The pair's own data folder could not be opened, so nothing was synced.").with_detail(core::os_words(&std::io::Error::from_raw_os_error(c as i32))).with_path(&path)),
        Err(w) => return Err(Failure::refused("The pair's own data folder is not a plain folder of VibeSync's own on this PC, so nothing was synced.", w.word()).with_path(&path)),
    };
    match f.list(10_000) {
        Ok(l) if l.entries.iter().any(|e| e.is_link()) => Err(Failure::refused("A link is in the pair's own data folder (where its state is written), so nothing was synced.", "data_link").with_path(&path)),
        Ok(_) => Ok(f),
        Err(e) => Err(Failure::new("io", "The pair's own data folder could not be listed, so nothing was synced.").with_detail(at_words(&e)).with_path(&path)),
    }
}

fn line_action(line: &str) -> Option<(String, J)> {
    let v: serde_json::Value = serde_json::from_str(line).ok()?;
    let a = v.as_array()?;
    let path = a.first()?.as_str()?.to_string();
    let action = a.get(5)?.as_str().and_then(|w| ACTION_VALUES.iter().copied().find(|x| *x == w))?;
    let why = a.get(3)?.as_str().and_then(|w| WHY_VALUES.iter().copied().find(|x| *x == w))?;
    Some((path, obj! { "action" => action, "why" => why }))
}

/// The rows that differ between the saved plan's and the new plan's (by their lines; the saved
/// ones may be cut at `WORK_SAVED`): `{ path, plan { action, why } | null, now { ... } | null }`.
fn diff_rows(saved: &[String], now: &[String]) -> (Vec<J>, u64) {
    use std::collections::{BTreeMap, HashSet};
    let a: HashSet<&String> = saved.iter().collect();
    let b: HashSet<&String> = now.iter().collect();
    let mut rows: BTreeMap<String, (Option<J>, Option<J>)> = BTreeMap::new();
    for l in saved.iter().filter(|l| !b.contains(l)) {
        if let Some((p, j)) = line_action(l) {
            rows.entry(p).or_default().0 = Some(j);
        }
    }
    for l in now.iter().filter(|l| !a.contains(l)) {
        if let Some((p, j)) = line_action(l) {
            rows.entry(p).or_default().1 = Some(j);
        }
    }
    let total = rows.len() as u64;
    let list = rows.into_iter().take(DIFF_LISTED).map(|(p, (was, now))| obj! { "path" => p, "plan" => was.unwrap_or(J::Null), "now" => now.unwrap_or(J::Null) }).collect();
    (list, total)
}

fn rows_changed(items: Vec<J>, total: u64) -> Failure {
    Failure::new("changed", "The pair is no longer as the plan saw it (error.items lists the rows that differ), so nothing was synced; make a new plan.").with_state("rows_changed").with_items(items).with_detail(format!("{total} rows differ"))
}

/// A plan's `--set` again, as `PlanLine` takes it.
fn plan_line_of(pf: &PlanFile, max: Duration) -> PlanLine {
    let conflicts = pf.conflicts.as_deref().map(|w| match w {
        "keep-left" => ConflictRule::KeepLeft,
        "keep-right" => ConflictRule::KeepRight,
        "keep-both" => ConflictRule::KeepBoth,
        _ => ConflictRule::Skip,
    });
    PlanLine {
        pair: pf.pair.id.clone(),
        mode: None,
        compare: Some(pf.compare),
        conflicts,
        sets: pf.sets.iter().filter_map(|(p, a)| Some((p.clone(), action_of(a)?))).collect(),
        all: false,
        max,
        sync_anyway: pf.anyway.is_some(),
        entries: pf.entries,
    }
}

/// `apply <plan id>` (and the background copy's): every check, then the window's sync.
fn apply_cmd(q: &ApplyLine, s: &Services, hooks: &mut Hooks) -> Outcome<J> {
    match apply_inner(q, s, hooks) {
        Ok(o) => o,
        Err(f) => Outcome::fail(f),
    }
}

/// Live checks only: `VIBESYNC_DEV_PAUSE` names a point (`started`, `step:N`, `removal`, `copy`,
/// `outcome`): there the apply says so in the dev home (`paused-<point>`, VibeSync's own local
/// folder) and waits until that file is removed (it goes on) or for ten minutes, to be killed or
/// to have a file changed under it (the kill tests and the changes during an apply). Never in a
/// shipped build.
#[cfg(feature = "dev-hooks")]
fn dev_pause(local: &Path, point: &str) {
    if std::env::var("VIBESYNC_DEV_PAUSE").as_deref() != Ok(point) {
        return;
    }
    let name = format!("paused-{}", point.replace(':', "-"));
    let Ok(f) = guard::own_folder(local, &[], true) else { return };
    if f.write(&name, b"", true).is_err() {
        return;
    }
    for _ in 0..3000 {
        std::thread::sleep(Duration::from_millis(200));
        if matches!(f.read_capped(&name, 16), Err(ReadRefusal::Missing)) {
            return;
        }
    }
}

#[cfg(not(feature = "dev-hooks"))]
fn dev_pause(_: &Path, _: &str) {}

fn apply_inner(q: &ApplyLine, s: &Services, hooks: &mut Hooks) -> Result<Outcome<J>, Failure> {
    let started = Instant::now();
    let max = s.max_override.unwrap_or(q.max);
    let deadline = started + max;
    // The plan, read as itself from the held plans folder; then its claim (lock and mark).
    let plans = plans_folder(s, false)?.ok_or_else(|| no_plan(&q.plan))?;
    let pf = load_plan(&plans, &q.plan, s)?;
    let mut claim = take_claim(plans, &q.plan)?;
    // The pair as saved now, by its id, still the plan's: both folders come from pairs.json (a
    // share among them because the person saved it there), never from the plan file.
    let pairs = saved_pairs(s)?;
    let p = pick(&pairs, &pf.pair.id)?.clone();
    if !same_pair(&p, &pf.pair) {
        return Err(Failure::new("changed", "The pair was changed since the plan was made (its folders, mode, compare method, exclusions or old-version days), so nothing was synced; make a new plan.").with_state("pair_changed"));
    }
    // Each side walked from its drive down and held until the end (`SideHold`: its own folder, and
    // the `.vibesync` of a side the sync writes: the right always, the left two-way); the pair's
    // data folder held.
    let places = saved_places(&pairs, s);
    let two = p.mode == Mode::TwoWay;
    let mut held_sides = [hold_side(&p, Side::Left, two, &places, s)?, hold_side(&p, Side::Right, true, &places, s)?];
    let data_hold = hold_data(&p.id, s)?;
    // Planned again, by the same rules plan judged, with the plan's choices.
    let line = plan_line_of(&pf, max);
    let replay = (pf.compare == Compare::Content).then(|| Replay { verdicts: pf.verdicts.iter().map(|v| (v.path.clone(), v.clone())).collect() });
    let bounds = Bounds::new(max, pf.entries, s);
    let m = match build(&line, s, replay.as_ref(), &bounds) {
        Ok(m) => m,
        Err(Halt::Out(mut o)) => {
            if let Some(e) = o.error.as_mut().filter(|e| e.code == "partial") {
                e.message = "The new plan stopped before it was done, so nothing was synced.".into();
            }
            return Ok(o);
        }
        Err(Halt::SetGone(g) | Halt::SetTwice(g) | Halt::SetIllegal(g, _)) => return Err(rows_changed(vec![obj! { "path" => g, "plan" => J::Null, "now" => J::Null }], 1)),
    };
    let vols = [volume_of(&m.left.checked), volume_of(&m.right.checked)];
    // The same folders on the same volumes as the plan saw, and as the walk holds them.
    for (k, v) in vols.iter().enumerate() {
        if saved_side(v) != pf.sides[k] || v.root != held_sides[k].ident {
            return Err(side_failure(Failure::new("changed", "A side of the pair is another folder or volume than the plan's (another drive, a folder replaced), so nothing was synced; make a new plan.").with_state("side_changed"), if k == 0 { &m.left } else { &m.right }));
        }
    }
    // Row for row: the digest of the new plan's rows is the saved one's.
    let (digest, now_work) = bind(&m.plan).ok_or_else(|| Failure::new("io", "SHA-256 is not available, so nothing was synced."))?;
    if digest != pf.digest {
        let (items, total) = diff_rows(&pf.work, &now_work);
        return Err(rows_changed(items, total));
    }
    // Every rule plan judged, again (`ready` in a plan file is never a key). The safety stop: no
    // hold, or a `--sync-anyway` plan whose hold now is within the numbers it was made with.
    let words = not_ready_words(&m, &vols);
    let hold_now = hold_bound(&m);
    if let Some(now) = hold_now
        && !pf.anyway.is_some_and(|b| b.covers(&now))
    {
        let side = |x: Option<(u64, u64)>| x.map_or(J::Null, |(removed, replaced)| obj! { "removed" => removed, "replaced" => replaced });
        return Err(Failure::refused("The safety stop holds this sync at more than the plan was made with (or the plan did not pass it with --sync-anyway), so nothing was synced.", "safety_stop").with_items(vec![obj! { "left" => side(now.left), "right" => side(now.right) }]));
    }
    if words.contains(&"side_emptied") {
        return Err(Failure::refused("A side holds no file VibeSync would sync though this pair synced before, and the plan did not pass that with --sync-anyway, so nothing was synced.", "side_emptied"));
    }
    if words.contains(&"mode_not_saved") {
        return Err(Failure::refused("The plan was made in a mode the pair does not have, so nothing was synced.", "mode_not_saved"));
    }
    if words.contains(&"no_space") {
        return Err(Failure::refused("A side has fewer free bytes than the plan copies there, so nothing was synced.", "no_space"));
    }
    if words.contains(&"too_big") {
        return Err(Failure::refused("The plan compared too many files by content to keep their verdicts, so nothing was synced.", "too_big"));
    }
    if words.contains(&"versions_blocked") {
        return Err(Failure::refused("A link or a file is where VibeSync keeps its markers and old versions in a folder of the pair (.vibesync or its versions), so nothing was synced.", "versions_blocked"));
    }
    if words.contains(&"nothing_to_do") {
        return Err(Failure::refused("The plan has nothing to do, so nothing was synced.", "nothing_to_do"));
    }
    if !held_sides.iter().all(side_still) {
        return Err(Failure::new("changed", "A folder of the pair is not the folder this apply holds (its path leads elsewhere now), so nothing was synced.").with_state("side_changed"));
    }
    // From here the sync may change things: the record says so, on the disk first.
    let now_ms = (s.now_ms)();
    let mut mark = Mark {
        state: "started".into(),
        plan: pf.id.clone(),
        pair_id: p.id.clone(),
        pair_name: p.name.clone(),
        mode: mode_word(p.mode).into(),
        owner_pid: Some(std::process::id()),
        owner_started: cli_runs::own_start(),
        started_ms: Some(now_ms),
        generation_before: Some(m.b.generation),
        marker_gens_before: if two { m.b.marker_gens } else { [None, m.b.marker_gens[1]] },
        ..Mark::default()
    };
    if let Err(e) = claim.write(&mark) {
        return Err(Failure::new("io", "The apply's record could not be written first, so nothing was synced.").with_state("unmarked").with_detail(at_words(&e)));
    }
    claim.keep = true;
    dev_pause(&s.paths.local_data, "started");
    let (rep, out, stopped, mut side_moved) = engine_sync(&p, &m, &held_sides, pf.anyway, s, hooks, deadline);
    dev_pause(&s.paths.local_data, "outcome");
    // The sides once more: still the folders this apply holds (the holds make anything else
    // impossible; checked all the same, never a warning on an `ok`).
    side_moved |= !held_sides.iter().all(side_still);
    // A `.vibesync` this apply made stays only when the sync began (`SideHold`'s drop removes it
    // otherwise, as on every refusal before the sync).
    for h in &mut held_sides {
        h.made_store &= !rep.started;
    }
    drop(held_sides);
    // A link that appeared in the pair's data folder while the engine wrote there by path.
    let data_link = data_hold.list(10_000).is_ok_and(|l| l.entries.iter().any(|e| e.is_link()));
    drop(data_hold);
    if rep.started {
        make_this_pcs(&p, s);
    }
    let (result, mut error) = applied_result(&p, &m, &rep, &out, stopped, q.limit, started, &mut mark);
    if rep.started && (side_moved || data_link) {
        let f = if side_moved {
            Failure::new("partial", "A folder of the pair led elsewhere during the sync, so its state was not saved (a two-way pair's next plan is a first sync, which removes nothing); result says what was done.").with_state("side_changed")
        } else {
            Failure::new("partial", "A link appeared in the pair's own data folder during the sync; result says what was done.").with_state("data_link")
        };
        mark.error_code = Some(f.code.into());
        mark.error_state = f.state.map(str::to_string);
        error = Some(f);
    }
    mark.ended_ms = Some((s.now_ms)());
    mark.owner_pid = None;
    mark.owner_started = None;
    mark.state = if rep.started { "done".into() } else { "refused".into() };
    // Refused before it began: nothing changed, the plan stays applicable (the record says why).
    let _ = claim.write(&mark);
    Ok(Outcome { result: if rep.started { Some(result) } else { None }, error })
}

/// A one-way pair from another PC, synced here by the caller's own apply: it is this PC's from
/// now on, as after the window's Sync, so its note goes. Best effort: the sync is done either way,
/// and a pair that could not be marked just says so once more.
fn make_this_pcs(p: &Pair, s: &Services) {
    let Some(here) = crate::portable::machine_id() else { return };
    if !p.from_another_pc(Some(&here)) {
        return;
    }
    let _ = change_pairs(s, |list| {
        if let Some(slot) = list.iter_mut().find(|x| x.id == p.id && x.from_another_pc(Some(&here))) {
            slot.machine = here.clone();
        }
        Ok(())
    });
}

/// A held side's saved path and its folder's identity (`root_still`).
type HeldRoot = (PathBuf, Option<Id>);

/// The window's own sync of the new plan (`run::sync`, as the window's Sync calls it), on this
/// thread, a watcher beside it for the deadline, a stop request, the live numbers and the sides.
/// Right before each step (`Control::check_step`): both sides' own folders, by their saved paths,
/// must still be the held ones (else the sync stops there, `no_state`: nothing more is done, no
/// state saved, no marker stamped; the fourth value says so), and the row's files must be the
/// plan's by file id (the engine checks size, time and presence itself): a row whose file is
/// another is left as `changed` and the sync goes on. The stop is the window's Cancel: between two
/// files, the state written for what was done. `anyway`: the safety stop's numbers the plan was
/// made with under --sync-anyway (the engine holds the plan to them too).
fn engine_sync(p: &Pair, m: &Built, holds: &[SideHold; 2], anyway: Option<HoldBound>, s: &Services, hooks: &Hooks, deadline: Instant) -> (run::Report, Outcomes, Option<&'static str>, bool) {
    use std::sync::atomic::{AtomicBool, AtomicUsize};
    let out = Outcomes::new(m.plan.rows.len());
    let mut ctl = Control::default();
    let cancel = ctl.cancel.clone();
    let no_state = ctl.no_state.clone();
    let sides: Arc<Vec<HeldRoot>> = Arc::new(holds.iter().map(|h| (h.saved.clone(), h.ident)).collect());
    let side_moved = Arc::new(AtomicBool::new(false));
    // The sides as they are, and if not: the sync stops before anything more, no state saved.
    let sides_hold = {
        let (sides, side_moved, no_state, cancel) = (sides.clone(), side_moved.clone(), no_state.clone(), cancel.clone());
        move || -> bool {
            if sides.iter().all(|(p, id)| root_still(p, *id)) {
                return true;
            }
            side_moved.store(true, Ordering::Relaxed);
            no_state.store(true, Ordering::Relaxed);
            cancel.store(1, Ordering::Relaxed);
            false
        }
    };
    // Each row's files, by its path, for the check before its step.
    let mut facts: HashMap<String, (Option<Ent>, Option<Ent>, bool)> = HashMap::new();
    for i in 0..m.plan.rows.len() {
        let r = &m.plan.rows[i];
        facts.insert(m.plan.rel(i), (r.l, r.r, matches!(r.effective, Action::RemoveLeft | Action::RemoveRight)));
    }
    let facts = Arc::new(facts);
    let roots = [m.left.checked.as_path().to_path_buf(), m.right.checked.as_path().to_path_buf()];
    let steps = Arc::new(AtomicUsize::new(0));
    let removal_seen = Arc::new(AtomicBool::new(false));
    {
        let (removals, local) = (facts.clone(), s.paths.local_data.clone());
        let (steps, removal_seen) = (steps.clone(), removal_seen.clone());
        // The dev pause points only (live checks): the checks are `check_step`'s, after it.
        ctl.before_step = Some(Box::new(move |rel: &str| {
            let n = steps.fetch_add(1, Ordering::Relaxed) + 1;
            dev_pause(&local, &format!("step:{n}"));
            if removals.get(rel).is_some_and(|f| f.2) && !removal_seen.swap(true, Ordering::Relaxed) {
                dev_pause(&local, "removal");
            }
        }));
        let (facts, sides_hold) = (facts.clone(), sides_hold.clone());
        ctl.check_step = Some(Box::new(move |rel: &str| {
            if !sides_hold() {
                return false;
            }
            let Some(&(l, r, _)) = facts.get(rel) else { return true };
            // Each of the row's files opened as the planner's reads open it (relative from the side
            // down, no link followed, sharing everything) and closed at once: another file (an id
            // that is not the plan's) leaves this row as changed.
            [l, r].into_iter().enumerate().all(|(k, e)| {
                let Some(e) = e.filter(|e| e.kind == Kind::File && e.id != 0) else { return true };
                !crate::held::look_at(&roots[k], rel).and_then(|f| crate::copy::stat_of(&f)).is_ok_and(|st| st.id != 0 && st.id != e.id)
            })
        }));
        let local = s.paths.local_data.clone();
        let copied = Arc::new(AtomicBool::new(false));
        ctl.during_copy = Some(Box::new(move |_: &str| {
            if !copied.swap(true, Ordering::Relaxed) {
                dev_pause(&local, "copy");
            }
        }));
    }
    let data = pair::pair_dir(&s.paths.local_data, &p.id);
    let now = (s.now_ms)().div_euclid(1000);
    // pairs.json once more under the pair's lock: the pair may have been pointed elsewhere while
    // this apply planned again.
    let pairs = s.paths.config.join("pairs.json");
    let req = run::Request { pair: p, plan: &m.plan, data: &data, generation: m.b.generation, zone: &*s.zone, now, anyway: anyway.map(|b| plan::Hold { left: b.left, right: b.right }), drive: s.drive(), pairs: Some(&pairs) };
    let finished = AtomicBool::new(false);
    let why: Mutex<Option<&'static str>> = Mutex::new(None);
    let rep = std::thread::scope(|sc| {
        sc.spawn(|| {
            let mut looks = 0u64;
            while !finished.load(Ordering::Relaxed) {
                std::thread::sleep(Duration::from_millis(LOOK_MS));
                looks += 1;
                // The sides between steps too (a long copy), about every half second.
                if looks.is_multiple_of(5) {
                    sides_hold();
                }
                let mut w = why.lock().unwrap_or_else(|e| e.into_inner());
                if w.is_none() && Instant::now() >= deadline {
                    *w = Some("time_limit");
                    ctl.cancel();
                }
                if w.is_none() && hooks.stop.is_some_and(|f| f()) {
                    *w = Some("stopped");
                    ctl.cancel();
                }
                drop(w);
                if let Some(f) = hooks.progress {
                    f(&ctl.snapshot());
                }
            }
        });
        let rep = run::sync(&req, &ctl, &out);
        finished.store(true, Ordering::Relaxed);
        rep
    });
    let moved = side_moved.load(Ordering::Relaxed);
    let stopped = if moved { None } else { *why.lock().unwrap_or_else(|e| e.into_inner()) };
    let stopped = stopped.filter(|_| rep.outcome == crate::pair::Outcome::Cancelled);
    (rep, out, stopped, moved)
}

fn outcome_counts(rep: &run::Report) -> Counts {
    Counts {
        copied_right: rep.copied_right,
        copied_left: rep.copied_left,
        removed_left: rep.removed_left,
        removed_right: rep.removed_right,
        moved: rep.moved,
        folders_made: rep.folders_made,
        folders_removed: rep.folders_removed,
        bytes: rep.bytes,
    }
}

fn counts_json(c: &Counts) -> J {
    obj! {
        "copied_right" => c.copied_right, "copied_left" => c.copied_left, "removed_left" => c.removed_left, "removed_right" => c.removed_right,
        "moved" => c.moved, "folders_made" => c.folders_made, "folders_removed" => c.folders_removed, "bytes" => c.bytes,
    }
}

fn rows_json(r: &RowCounts) -> J {
    obj! { "done" => r.done, "failed" => r.failed, "changed" => r.changed, "left_alone" => r.left_alone, "not_reached" => r.not_reached }
}

fn record_row_json(r: &RecordRow) -> J {
    let mut o = obj! { "path" => r.path.clone() };
    if r.lossy {
        o.set("lossy", true);
    }
    o.set("action", r.action.clone());
    o.set("result", r.result.clone());
    o.set("why", r.why.clone());
    o
}

/// Which side an old-versions folder of this sync is in (`run::Report::versions`: `<side>\.vibesync\
/// versions\<stamp>`).
fn version_side(p: &Pair, folder: &Path) -> &'static str {
    if folder.starts_with(&p.right) || folder.starts_with(crate::scan::long(&p.right)) { "right" } else { "left" }
}

/// The sync's refusal before it began (`run::Refused`, never its sentence), in the family's codes.
fn refusal_of(r: Option<run::Refused>) -> Failure {
    use run::Refused as R;
    match r {
        Some(R::SideMissing { side, connected: true }) => Failure::new("not_found", "A folder of the pair is not there (moved or deleted?), so nothing was synced.").with_state("side_missing").with_items(vec![J::from(side_word(side))]),
        Some(R::SideMissing { side, connected: false }) => Failure::new("not_found", "The drive of a folder of the pair is not connected, so nothing was synced.").with_state("not_connected").with_items(vec![J::from(side_word(side))]),
        Some(R::Busy) => Failure::new("busy", "This pair is being synced in a VibeSync window or by another apply right now, so nothing was synced.").with_state("syncing"),
        Some(R::Lock) => Failure::new("io", "The pair's lock could not be taken, so nothing was synced.").with_state("lock_failed"),
        Some(R::SyncedSince) => Failure::new("changed", "The pair was synced from another VibeSync since this plan was checked, so nothing was synced; make a new plan.").with_state("synced_since"),
        Some(R::PairChanged) => Failure::new("changed", "The pair was changed or removed while this apply ran. Nothing was synced. Make a new plan.").with_state("pair_changed"),
        Some(R::StateUnreadable) => Failure::new("io", "The pair's last-sync state could not be read, so nothing was synced.").with_state("state_unreadable"),
        Some(R::NotCompared(side)) => Failure::new("changed", "A folder of the pair is not the one the plan matched to its state (another drive?), so nothing was synced; make a new plan.").with_state("not_as_compared").with_items(vec![J::from(side_word(side))]),
        Some(R::MarkerUnreadable(side)) => Failure::new("io", "A folder's VibeSync marker could not be read, so nothing was synced.").with_state("marker_unreadable").with_items(vec![J::from(side_word(side))]),
        Some(R::CannotWrite(side)) => Failure::new("io", "A folder of the pair cannot be written to, so nothing was synced.").with_state("cannot_write").with_items(vec![J::from(side_word(side))]),
        Some(R::SafetyStop(now)) => {
            let side = |x: Option<(u64, u64)>| x.map_or(J::Null, |(removed, replaced)| obj! { "removed" => removed, "replaced" => replaced });
            Failure::refused("The safety stop holds this sync at more than the plan was made with (or the plan did not pass it with --sync-anyway), so nothing was synced.", "safety_stop").with_items(vec![obj! { "left" => side(now.left), "right" => side(now.right) }])
        }
        None => Failure::new("io", "The sync did not start, so nothing was synced."),
    }
}

/// apply's result from the run's own report and each row's outcome (never read back from the disk),
/// and its error: none (all done), `partial` (some rows not done, or stopped, or a side lost or the
/// disk full: exactly what was done is in the result), or the refusal when the sync did not start.
/// The record (`mark`) gets the same.
#[allow(clippy::too_many_arguments)]
fn applied_result(p: &Pair, m: &Built, rep: &run::Report, out: &Outcomes, stopped: Option<&'static str>, limit: usize, started: Instant, mark: &mut Mark) -> (J, Option<Failure>) {
    let plan = &m.plan;
    let mut rows = RowCounts::default();
    let (mut failed, mut changed, mut left, mut unreached) = (Vec::new(), Vec::new(), Vec::new(), Vec::new());
    let mut paths: std::collections::HashSet<String> = std::collections::HashSet::new();
    for i in 0..plan.rows.len() {
        let r = &plan.rows[i];
        let rel = plan.rel(i);
        let lossy = [r.l, r.r].iter().flatten().any(|e| e.kind == Kind::BadName);
        let row = |result: &str, why: Option<String>| RecordRow { path: rel.clone(), lossy, action: action_word(r.effective).to_string(), result: result.to_string(), why };
        let work = r.shape != Shape::MovedAway && r.shape != Shape::Special && r.effective != Action::Skip && (r.effective != Action::Same || r.case_fix.is_some());
        match out.get(i) {
            Done::Done => rows.done += u64::from(work),
            Done::Failed => {
                rows.failed += 1;
                failed.push(row("failed", out.why(i)));
            }
            Done::Left => match out.why(i) {
                Some(w) if w == run::CHANGED => {
                    rows.changed += 1;
                    changed.push(row("changed", Some(w)));
                }
                Some(w) => {
                    rows.left_alone += 1;
                    left.push(row("left_alone", Some(w)));
                }
                None => {}
            },
            Done::Pending if work && rep.started => {
                rows.not_reached += 1;
                unreached.push(row("not_reached", None));
            }
            Done::Pending => {}
        }
        paths.insert(rel);
    }
    // Files inside a folder copied whole that could not be: no rows of their own.
    let mut warnings = Vec::new();
    for (path, why) in &rep.failures {
        if path.is_empty() {
            warnings.push(why.clone());
        } else if !paths.contains(path) {
            rows.failed += 1;
            failed.push(RecordRow { path: path.clone(), lossy: false, action: "copy".into(), result: if why == run::CHANGED { "changed".into() } else { "failed".into() }, why: Some(why.clone()) });
        }
    }
    let all: Vec<RecordRow> = failed.into_iter().chain(changed).chain(left).chain(unreached).collect();
    let items_total = all.len() as u64;
    let versions: Vec<(String, String)> = rep.versions.iter().map(|v| (version_side(p, v).to_string(), core::lossy_os(v.as_os_str()).0)).collect();
    let counts = outcome_counts(rep);
    let name = core::clean_name(&p.name, NAME_SHOWN);
    let outcome = outcome_word(rep.outcome);
    // The record: the rows that were not done (at most RECORD_ROWS), the counts, the folders.
    mark.outcome = Some(outcome.into());
    mark.counts = Some(counts.clone());
    mark.rows = Some(rows.clone());
    mark.items = all.iter().take(RECORD_ROWS).cloned().collect();
    mark.items_total = items_total;
    mark.versions = versions.clone();
    mark.warnings.extend(warnings.iter().cloned());
    mark.state_saved = Some(rep.state_saved);
    mark.stopped = stopped.map(str::to_string);
    if !rep.started {
        let f = refusal_of(rep.refused);
        mark.error_code = Some(f.code.into());
        mark.error_state = f.state.map(str::to_string);
        return (J::Null, Some(f));
    }
    // Which of the two it was is the engine's own word (`Report::halted`), never a second look at
    // the folders: a share that dropped may be back by now, and a full disk's side may be gone.
    let lost = matches!(rep.halted, Some(run::Halted::Lost(_)));
    let error = match (rep.outcome, stopped) {
        (crate::pair::Outcome::Ok, _) => None,
        (crate::pair::Outcome::Warnings, _) => Some(Failure::new("partial", "The sync ran and some rows were not done (result says which and why); plan again for the rest.")),
        (crate::pair::Outcome::Cancelled, w) => Some(Failure::new("partial", "The sync stopped before it was done (result says what was done); plan again for the rest.").with_state(w.unwrap_or("stopped"))),
        (crate::pair::Outcome::Failed, _) if lost => Some(Failure::new("partial", "A folder of the pair went away during the sync (result says what was done before); plan again once it is back.").with_state("side_lost")),
        (crate::pair::Outcome::Failed, _) => Some(Failure::new("partial", "The disk filled during the sync (result says what was done before); free some space and plan again.").with_state("disk_full")),
    };
    if let Some(e) = &error {
        mark.error_code = Some(e.code.into());
        mark.error_state = e.state.map(str::to_string);
    }
    let removed = counts.removed_left + counts.removed_right;
    let mut summary = format!(
        "{name} ({}): {} copied right, {} copied left, {} removed, {} moved",
        mode_word(p.mode),
        crate::format::count(counts.copied_right),
        crate::format::count(counts.copied_left),
        crate::format::count(removed),
        crate::format::count(counts.moved)
    );
    let not_done = rows.failed + rows.changed + rows.not_reached;
    if not_done > 0 {
        summary.push_str(&format!("; {} not done", crate::format::count(not_done)));
    }
    summary.push('.');
    if !versions.is_empty() {
        summary.push_str(" Every file it replaced or removed was kept as an old version first.");
    }
    if let Some(w) = stopped {
        summary = format!("The sync stopped before it was done ({}): {summary}", w.replace('_', " "));
    }
    let list: Vec<J> = all.iter().take(limit).map(record_row_json).collect();
    let r = J::result(
        summary,
        vec![
            ("plan", J::from(mark.plan.clone())),
            ("pair", obj! { "id" => p.id.clone(), "name" => p.name.clone() }),
            ("mode", J::from(mode_word(m.mode))),
            ("outcome", J::from(outcome)),
            ("counts", counts_json(&counts)),
            ("rows", rows_json(&rows)),
            ("items", J::Arr(list)),
            ("items_total", J::from(items_total)),
            ("more", J::from(items_total > limit as u64)),
            ("versions", J::Arr(versions.iter().map(|(sd, f)| obj! { "side" => sd.clone(), "folder" => f.clone() }).collect())),
            ("warnings", J::Arr(mark.warnings.iter().map(|w| J::from(w.clone())).collect())),
            ("state_saved", J::from(rep.state_saved)),
            ("stopped", J::from(stopped)),
            ("elapsed_ms", J::from(started.elapsed().as_millis() as u64)),
        ],
    );
    (r, error)
}

// ---------- history: the marks, a dead owner's settled ----------

/// Whether a sync of the pair had begun changing things, by its markers now against those before
/// (a sync zeroes the markers of the sides it writes before anything else) and its state's
/// generation (a new one: it ran to its end): `yes`, `no` or `unknown`; and whether its state was
/// saved. Read through the same checks as `plan` (the pair's folders as saved, a saved share
/// included, no link followed).
fn began_now(m: &Mark, s: &Services) -> (&'static str, Option<bool>) {
    let data = pair::pair_dir(&s.paths.local_data, &m.pair_id);
    let gen_now = state_gen(&data, s).ok();
    if let (Some(now), Some(before)) = (gen_now, m.generation_before)
        && now != before
    {
        return ("yes", Some(true));
    }
    let Ok(pairs) = saved_pairs(s) else { return ("unknown", None) };
    let Some(p) = pairs.iter().find(|p| p.id == m.pair_id && pair::valid_id(&p.id)) else { return ("unknown", None) };
    let places = saved_places(&pairs, s);
    let sides: &[Side] = if m.mode == "two-way" { &[Side::Left, Side::Right] } else { &[Side::Right] };
    let mut all_as_before = true;
    for &side in sides {
        let Ok(at) = side_text(p, side, &places, s) else { return ("unknown", Some(false)) };
        if side_open(&at, &places, s).is_err() {
            return ("unknown", Some(false));
        }
        let k = if side == Side::Left { 0 } else { 1 };
        match read_marker(&at.checked, &p.id) {
            Ok(Marker::Is(mk)) if mk.pair == p.id && mk.side == side_word(side) => {
                if mk.generation == 0 && m.marker_gens_before[k] != Some(0) {
                    return ("yes", Some(false));
                }
                // Zero before (an earlier sync was killed too) and zero now says nothing either way.
                all_as_before &= mk.generation != 0 && Some(mk.generation) == m.marker_gens_before[k];
            }
            Ok(Marker::Missing) => all_as_before &= m.marker_gens_before[k].is_none(),
            _ => all_as_before = false,
        }
    }
    (if all_as_before { "no" } else { "unknown" }, Some(false))
}

/// Every `started` mark whose owner is gone (no process of that pid with that start), settled as
/// `interrupted` under the plan's own lock (a live apply holds it: then left), from a fresh read,
/// with what the pair's state and markers say now (`began_now`). Only `only` when given. How many.
fn settle_orphans(s: &Services, only: Option<&str>) -> usize {
    let Ok(Some(plans)) = plans_folder(s, false) else { return 0 };
    let Ok(listing) = plans.list(100_000) else { return 0 };
    let mut settled = 0;
    for e in &listing.entries {
        let Some(id) = e.name.to_str().and_then(|n| n.strip_suffix(".applied")).filter(|id| is_plan_id(id)) else { continue };
        if only.is_some_and(|o| o != id) || !e.is_plain_file() {
            continue;
        }
        let Some(m) = read_mark(&plans, id) else { continue };
        if m.state != "started" || m.owner_pid.is_some_and(|pid| (s.alive)(pid, m.owner_started)) {
            continue;
        }
        let Ok(_lock) = plans.lock(&format!("{id}.lock")) else { continue };
        let Some(mut m) = read_mark(&plans, id).filter(|m| m.state == "started") else { continue };
        if m.owner_pid.is_some_and(|pid| (s.alive)(pid, m.owner_started)) {
            continue;
        }
        let (began, saved) = began_now(&m, s);
        m.state = "interrupted".into();
        m.began = Some(began.into());
        m.state_saved = saved;
        m.ended_ms = Some((s.now_ms)());
        m.owner_pid = None;
        m.owner_started = None;
        m.error_code = Some("io".into());
        m.error_state = Some("interrupted".into());
        if plans.write(&format!("{id}.applied"), &serde_json::to_vec_pretty(&m).unwrap_or_default(), true).is_ok() {
            settled += 1;
        }
    }
    settled
}

fn ms_time(ms: Option<i64>) -> J {
    J::from(ms.and_then(core::rfc3339_ms))
}

/// A record from the disk, rebuilt from its typed fields only, each one judged (words from the
/// lists, texts capped): None when it is not one of this app's.
fn record_json(m: &Mark, id: &str) -> Option<J> {
    let state = MARK_VALUES.iter().copied().find(|w| *w == m.state)?;
    if !pair::valid_id(&m.pair_id) && state != "claimed" {
        return None;
    }
    let word = |list: &[&'static str], v: &Option<String>| -> Option<J> {
        match v {
            None => Some(J::Null),
            Some(t) => list.iter().copied().find(|w| *w == t).map(J::from),
        }
    };
    let text = |t: &str| t.chars().take(32_767).collect::<String>();
    let items: Vec<J> = m
        .items
        .iter()
        .take(RECORD_ROWS)
        .filter(|r| ROW_RESULT_VALUES.contains(&r.result.as_str()))
        .map(|r| record_row_json(&RecordRow { path: text(&r.path), lossy: r.lossy, action: ACTION_VALUES.iter().copied().find(|w| *w == r.action).unwrap_or("copy_right").to_string(), result: r.result.clone(), why: r.why.as_deref().map(text) }))
        .collect();
    let error = match (&m.error_code, &m.error_state) {
        (None, _) => J::Null,
        (Some(c), st) => {
            let code = ["partial", "io", "changed", "refused", "busy", "not_found"].into_iter().find(|x| x == c)?;
            let state = st.as_deref().and_then(|w| core::declared_state(&APP, w));
            obj! { "code" => code, "state" => state }
        }
    };
    Some(obj! {
        "plan" => id,
        "pair" => obj! { "id" => m.pair_id.clone(), "name" => core::clean_name(&m.pair_name, 256) },
        "mode" => word(MODE_WORDS, &Some(m.mode.clone())).unwrap_or(J::Null),
        "state" => state,
        "began" => word(BEGAN_VALUES, &m.began)?,
        "started" => ms_time(m.started_ms),
        "ended" => ms_time(m.ended_ms),
        "outcome" => word(OUTCOME_VALUES, &m.outcome)?,
        "counts" => m.counts.as_ref().map_or(J::Null, counts_json),
        "rows" => m.rows.as_ref().map_or(J::Null, rows_json),
        "items" => J::Arr(items),
        "items_total" => m.items_total,
        "versions" => J::Arr(m.versions.iter().take(2).map(|(sd, f)| obj! { "side" => if sd == "right" { "right" } else { "left" }, "folder" => text(f) }).collect()),
        "warnings" => J::Arr(m.warnings.iter().take(20).map(|w| J::from(text(w))).collect()),
        "state_saved" => m.state_saved,
        "stopped" => word(&["time_limit", "stopped"], &m.stopped)?,
        "error" => error,
    })
}

fn history_cmd(q: &HistoryLine, s: &Services, call: &Call) -> Outcome<J> {
    let only_pair = match q.pair.as_deref() {
        None => None,
        Some(given) => match saved_pairs(s).and_then(|v| pick(&v, given).map(|p| p.id.clone())) {
            Ok(id) => Some(id),
            Err(f) => return Outcome::fail(f),
        },
    };
    let settled = settle_orphans(s, None);
    let plans = match plans_folder(s, false) {
        Ok(p) => p,
        Err(f) => return Outcome::fail(f),
    };
    let mut ids: Vec<String> = match &plans {
        None => Vec::new(),
        Some(f) => match f.list(100_000) {
            Ok(l) => l.entries.iter().filter(|e| e.is_plain_file()).filter_map(|e| e.name.to_str().and_then(|n| n.strip_suffix(".applied")).filter(|id| is_plan_id(id)).map(str::to_string)).collect(),
            Err(e) => return Outcome::fail(Failure::new("io", "VibeSync's plans folder could not be listed.").with_detail(at_words(&e))),
        },
    };
    ids.sort_unstable_by(|a, b| b.cmp(a));
    let mut rows = Vec::new();
    // At most a thousand records past the limit are read (planted files cannot make it read
    // without end).
    for id in ids.iter().take(q.limit + 1000) {
        let Some(m) = plans.as_ref().and_then(|f| read_mark(f, id)) else { continue };
        if only_pair.as_ref().is_some_and(|p| *p != m.pair_id) || (m.state == "claimed" && m.pair_id.is_empty()) {
            continue;
        }
        if let Some(j) = record_json(&m, id) {
            rows.push(j);
        }
    }
    let n = rows.len();
    let summary = match n {
        0 => "No apply has a record.".to_string(),
        1 => "1 apply has a record.".to_string(),
        n => format!("{} applies have a record.", crate::format::count(n as u64)),
    };
    let summary = if settled > 0 { format!("{summary} {settled} interrupted one(s) settled now.") } else { summary };
    let mut r = J::result(summary, vec![("settled", J::from(settled))]);
    core::put_list(&mut r, call.parsed(), "applies", rows);
    Outcome::ok(r)
}

// ---------- background applies: `start apply` on the vibeware-cli library's `cli_runs` ----------

/// A background run's command (apply or plan) and last saved result (its whole `result` object),
/// once its copy has taken its file over: the panic's mark (`mark_failed`) writes it again with
/// state failed.
static LIVE_RUN: Mutex<Option<(&'static str, J)>> = Mutex::new(None);

/// The runs folder, for `refused_copy` (core's hooks get no services): set once in `run`.
static RUNS_DIR: std::sync::OnceLock<PathBuf> = std::sync::OnceLock::new();

fn runs_config(s: &Services) -> cli_runs::Config {
    let mut c = cli_runs::Config::new("vibesync", s.paths.local_data.join("runs"), CHILD);
    c.read_cap = RUN_FILE_CAP;
    c.elevated = s.protect_system;
    c
}

/// A background run's document as its run file holds it: the envelope of `apply` or `plan`.
fn run_document(command: &str, result: &J, error: Option<&Failure>) -> String {
    core::render(&APP, guard::elevation(), Some(command), Some(result), error)
}

/// Core's panic hook, last (`App.on_panic`): a background run's file marked failed
/// (`cli_runs::panic_mark`), from its last saved result with only `state` and `summary` changed.
fn mark_failed(at: Option<&str>) {
    let last = match LIVE_RUN.try_lock() {
        Ok(g) => g.clone(),
        Err(std::sync::TryLockError::Poisoned(e)) => e.into_inner().clone(),
        Err(std::sync::TryLockError::WouldBlock) => None,
    };
    if let Some((command, result)) = last {
        cli_runs::panic_mark(failed_document(command, result, at).as_bytes());
    }
}

/// The run file a panic leaves: the last saved result with only its state (failed) and summary
/// changed, and error internal with the panic's place in the code: `status` and `runs` read it back
/// as any other run file.
fn failed_document(command: &'static str, mut result: J, at: Option<&str>) -> String {
    result.set("summary", if command == "plan" { PLAN_FAILED } else { "The background apply failed before it was done; history has its record." });
    result.set("state", "failed");
    let f = Failure { detail: at.map(str::to_string), ..Failure::new("internal", INTERNAL) };
    run_document(command, &result, Some(&f))
}

/// A failed background plan's summary.
const PLAN_FAILED: &str = "The background plan failed before it was done; nothing was planned.";

/// Core refused the background copy's line before its body ran (`App.on_refused`): `start` hears
/// of it (`cli_runs::refuse_start`) instead of waiting in vain.
fn refused_copy(args: &[OsString], f: &Failure, _doc: &str) {
    let Some(id) = args.get(1).and_then(|a| a.to_str()).filter(|a| cli_runs::is_id(a)) else { return };
    let Some(dir) = RUNS_DIR.get().cloned() else { return };
    let r = with_state(cli_runs::Refusal::new(f.code, "The background run did not begin."), f.state);
    cli_runs::refuse_start(&cli_runs::Config::new("vibesync", dir, CHILD), id, &r);
}

/// The run machinery's refusal with a failure's state word beside it, when it has one.
fn with_state(r: cli_runs::Refusal, st: Option<&'static str>) -> cli_runs::Refusal {
    match st {
        Some(w) => r.state(w),
        None => r,
    }
}

/// What the run machinery needs from VibeSync: its error type, its path rule and reader, its waits
/// and its copy.
struct RunHost<'a> {
    svc: &'a Services,
}

impl cli_runs::Host for RunHost<'_> {
    type Err = Failure;
    fn refuse(&self, r: cli_runs::Refusal) -> Failure {
        let mut f = Failure::new(r.code, r.message);
        if let Some(p) = &r.path {
            f = f.with_path(p);
        }
        f.state = r.state.as_deref().and_then(|w| core::declared_state(&APP, w));
        f.detail = r.detail;
        f.items = r.items.into_iter().map(J::from).collect();
        f.value = r.value;
        f
    }
    fn read(&self, path: &Path, cap: u64, what: &'static str) -> Result<Vec<u8>, Failure> {
        let c = guard::check_path(path, &self.svc.cwd, self.svc).map_err(|r| core::path_refusal(&APP, what, path, r))?;
        guard::read_capped(&c, cap).map_err(|e| {
            let shown = c.shown();
            let p = shown.as_path();
            match e {
                ReadRefusal::Missing => Failure::new("not_found", "There is no such run file.").with_path(p),
                ReadRefusal::Io(io) => Failure::new("io", "The run file could not be read.").with_path(p).with_detail(core::os_words(&io)),
                ReadRefusal::TooBig => Failure::refused("That file is too big to be a run file.", "too_big").with_path(p),
                ReadRefusal::Device => Failure::refused("That names a device, not a file, so it is no run file.", "device").with_path(p),
                ReadRefusal::Link | ReadRefusal::Elsewhere => Failure::refused("That name leads elsewhere, so it is no run file.", e.word()).with_path(p),
                ReadRefusal::NotAFile => Failure::refused("That is not a file, so it is no run file.", "not_a_file").with_path(p),
            }
        })
    }
    fn check_output(&self, path: &Path) -> Result<(), Failure> {
        run_file_place(path, self.svc).map(|_| ())
    }
    fn pause(&self, ms: u64) {
        std::thread::sleep(Duration::from_millis(ms));
    }
    fn spawn(&self, args: &[OsString], dir: &Path) -> Result<cli_runs::Process, String> {
        (self.svc.spawn)(args, dir)
    }
    fn alive(&self, pid: u32, started: Option<i64>) -> bool {
        (self.svc.alive)(pid, started)
    }
}

/// A run file's place, as its background copy takes it over or the machinery reads a recorded
/// one: the path rule first, then the output rule (a file already there allowed), except that the
/// runs folder's own `<id>.json` is VibeSync writing its own data.
fn run_file_place(p: &Path, s: &Services) -> Result<Checked, Failure> {
    let refused = |r: guard::Refusal| core::file_refusal(&APP, "run file", &[".json"], p, r);
    let c = guard::check_path(p, &s.cwd, s).map_err(refused)?;
    let own_name = c.as_path().file_name().and_then(|n| n.to_str()).and_then(|n| n.strip_suffix(".json")).is_some_and(cli_runs::is_id);
    let runs = s.paths.local_data.join("runs");
    if own_name && let Some(folder) = c.parent() {
        let is_runs = guard::inside(&folder, std::slice::from_ref(&runs)).map_err(refused)? && guard::contains(&folder, std::slice::from_ref(&runs)).map_err(refused)?;
        if is_runs {
            return match (s.probe)(&folder) {
                Probe::Folder => Ok(c),
                Probe::Unknown => Err(refused(guard::Refusal::UnknownFolder)),
                Probe::Elsewhere => Err(refused(guard::Refusal::LinkElsewhere)),
                Probe::Missing | Probe::File | Probe::Device => Err(refused(guard::Refusal::NoFolder)),
            };
        }
    }
    let (protected, _) = guard::protected_on_pc(&s.own(), s.protect_system);
    guard::check_output(&c, &[".json"], true, &protected, &*s.probe).map_err(refused)?;
    Ok(c)
}

/// The local time now as `YYYYMMDD-HHMMSS` (a run id's start).
fn stamp(s: &Services) -> String {
    let now = (s.now_ms)();
    let off = core::local_offset_min(now.div_euclid(1000)).unwrap_or(0);
    let local = now.div_euclid(1000) + i64::from(off) * 60;
    let (y, m, d) = core::civil_from_days(local.div_euclid(86_400));
    let t = local.rem_euclid(86_400);
    format!("{y:04}{m:02}{d:02}-{:02}{:02}{:02}", t / 3600, t / 60 % 60, t % 60)
}

/// A background apply's brief result once it ended (counts only; history has the rows).
#[derive(Clone, Debug, PartialEq)]
struct AppliedBrief {
    outcome: &'static str,
    counts: Counts,
    rows: RowCounts,
    state_saved: bool,
    stopped: Option<&'static str>,
}

/// What a background apply's run file says.
#[derive(Clone, Debug, PartialEq)]
struct RunNow {
    id: String,
    file: PathBuf,
    pid: Option<u32>,
    pid_started: Option<i64>,
    plan: String,
    state: cli_runs::RunState,
    phase: &'static str,
    files_done: u64,
    files_total: u64,
    bytes_done: u64,
    bytes_total: u64,
    current: Option<String>,
    applied: Option<AppliedBrief>,
    /// The error the run ended with: its code and state.
    error: Option<(&'static str, Option<&'static str>)>,
}

/// A file being worked on, as a run file holds it: at most `CURRENT_CAP` characters, a character
/// below U+0020 written as `?` (the rebuild refuses one).
fn current_text(rel: &str) -> Option<String> {
    (!rel.is_empty()).then(|| rel.chars().take(CURRENT_CAP).map(|c| if c < ' ' { '?' } else { c }).collect())
}

fn phase_word(p: run::Phase) -> &'static str {
    match p {
        run::Phase::Starting => "starting",
        run::Phase::Comparing | run::Phase::Reading => "planning",
        run::Phase::Syncing => "syncing",
        run::Phase::Removing => "removing",
        run::Phase::Tidying => "tidying",
    }
}

impl RunNow {
    fn summary(&self) -> String {
        use crate::format::count;
        match (self.state, &self.applied) {
            (cli_runs::RunState::Failed, _) => "The background apply failed before it was done; history has its record.".to_string(),
            (cli_runs::RunState::Stopped, Some(a)) => format!("The background apply was stopped: {} files copied, {} removed (kept as old versions).", count(a.counts.copied_left + a.counts.copied_right), count(a.counts.removed_left + a.counts.removed_right)),
            (cli_runs::RunState::Stopped, None) => "The background apply was stopped before it synced anything.".to_string(),
            (_, Some(a)) => format!(
                "The background apply has ended ({}): {} files copied, {} removed (kept as old versions), {} not done.",
                a.outcome,
                count(a.counts.copied_left + a.counts.copied_right),
                count(a.counts.removed_left + a.counts.removed_right),
                count(a.rows.failed + a.rows.changed + a.rows.not_reached)
            ),
            (cli_runs::RunState::Waiting, _) => "The background apply is about to begin.".to_string(),
            _ if self.phase == "planning" || self.phase == "starting" => "The background apply is checking the plan.".to_string(),
            _ => format!("The background apply is syncing: {} of {} files.", count(self.files_done), count(self.files_total)),
        }
    }

    fn json(&self) -> J {
        let (file, lossy) = core::lossy_os(self.file.as_os_str());
        let mut run = obj! { "id" => self.id.clone(), "file" => file, "pid" => self.pid, "pid_started" => self.pid_started, "plan" => self.plan.clone() };
        if lossy {
            run.set("lossy", true);
        }
        let applied = self.applied.as_ref().map_or(J::Null, |a| obj! { "outcome" => a.outcome, "counts" => counts_json(&a.counts), "rows" => rows_json(&a.rows), "state_saved" => a.state_saved, "stopped" => a.stopped });
        J::result(
            self.summary(),
            vec![
                ("command", J::from("apply")),
                ("state", J::from(self.state.word())),
                ("run", run),
                ("phase", J::from(self.phase)),
                ("files_done", J::from(self.files_done)),
                ("files_total", J::from(self.files_total)),
                ("bytes_done", J::from(self.bytes_done)),
                ("bytes_total", J::from(self.bytes_total)),
                ("current", J::from(self.current.clone())),
                ("applied", applied),
            ],
        )
    }

    fn document(&self) -> String {
        let f = self.error.map(|(code, st)| {
            let mut f = Failure::new(code, run_error_message(code));
            f.state = st;
            f
        });
        run_document("apply", &self.json(), f.as_ref())
    }

    /// A run file's result, rebuilt from its typed fields (each one judged); None when it is not a
    /// VibeSync apply's document.
    fn from_value(doc: &serde_json::Value, cfg: &cli_runs::Config) -> Option<RunNow> {
        use serde_json::Value as V;
        if doc.get("app")?.as_str()? != "vibesync" || doc.get("command")?.as_str()? != "apply" {
            return None;
        }
        let r = doc.get("result")?;
        let state = cfg.state(r.get("state")?.as_str()?)?;
        let m = r.get("run")?;
        let u = |v: &V, k: &str| v.get(k)?.as_u64();
        let current = match r.get("current")? {
            V::Null => None,
            V::String(t) if t.chars().count() <= CURRENT_CAP && !t.chars().any(|c| c < ' ') => Some(t.clone()),
            _ => return None,
        };
        let applied = match r.get("applied")? {
            V::Null => None,
            a => {
                let c = a.get("counts")?;
                let w = a.get("rows")?;
                Some(AppliedBrief {
                    outcome: OUTCOME_VALUES.iter().copied().find(|x| Some(*x) == a.get("outcome").and_then(V::as_str))?,
                    counts: Counts {
                        copied_right: u(c, "copied_right")?,
                        copied_left: u(c, "copied_left")?,
                        removed_left: u(c, "removed_left")?,
                        removed_right: u(c, "removed_right")?,
                        moved: u(c, "moved")?,
                        folders_made: u(c, "folders_made")?,
                        folders_removed: u(c, "folders_removed")?,
                        bytes: u(c, "bytes")?,
                    },
                    rows: RowCounts { done: u(w, "done")?, failed: u(w, "failed")?, changed: u(w, "changed")?, left_alone: u(w, "left_alone")?, not_reached: u(w, "not_reached")? },
                    state_saved: a.get("state_saved")?.as_bool()?,
                    stopped: match a.get("stopped")? {
                        V::Null => None,
                        V::String(t) => Some(["time_limit", "stopped"].into_iter().find(|x| x == t)?),
                        _ => return None,
                    },
                })
            }
        };
        let error = match doc.get("error") {
            None => None,
            Some(e) => {
                let code = ["partial", "io", "internal", "refused", "busy", "not_found", "changed", "usage"].into_iter().find(|c| e.get("code").and_then(V::as_str) == Some(*c))?;
                let st = match e.get("state") {
                    None => None,
                    Some(x) => Some(core::declared_state(&APP, x.as_str()?)?),
                };
                Some((code, st))
            }
        };
        Some(RunNow {
            id: m.get("id")?.as_str().filter(|x| cli_runs::is_id(x))?.to_string(),
            file: PathBuf::from(m.get("file")?.as_str()?),
            pid: match m.get("pid")? {
                V::Null => None,
                x => Some(u32::try_from(x.as_u64()?).ok()?),
            },
            pid_started: match m.get("pid_started")? {
                V::Null => None,
                x => Some(x.as_i64()?),
            },
            plan: m.get("plan")?.as_str().filter(|x| is_plan_id(x))?.to_string(),
            state,
            phase: PHASE_VALUES.iter().copied().find(|x| Some(*x) == r.get("phase").and_then(V::as_str))?,
            files_done: u(r, "files_done")?,
            files_total: u(r, "files_total")?,
            bytes_done: u(r, "bytes_done")?,
            bytes_total: u(r, "bytes_total")?,
            current,
            applied,
            error,
        })
    }
}

/// A run's error, in our own fixed words (a run file's own message is never reprinted).
fn run_error_message(code: &str) -> &'static str {
    match code {
        "partial" => "The background apply ended with part of its work not done.",
        "internal" => "The background apply failed.",
        "io" => "The background apply did not finish.",
        _ => "The background apply did not do what was asked.",
    }
}

/// `start apply ...` or `start plan ...`.
fn start_job(job: &Job, call: &Call, s: &Services) -> Result<J, Failure> {
    match job {
        Job::Apply(q) => start_apply(q, call, s),
        Job::Plan(q) => start_plan(q, call, s),
    }
}

/// `start plan <pair> ...`: the plan detached. The pair is picked now as plan picks it (no such
/// pair, two of that name: answered here, before a copy starts; the copy plans from scratch).
fn start_plan(q: &PlanLine, call: &Call, s: &Services) -> Result<J, Failure> {
    let pairs = saved_pairs(s)?;
    pick(&pairs, &q.pair)?;
    let cfg = runs_config(s);
    let host = RunHost { svc: s };
    let out = call.file("--out");
    let shown_out = out.map(|o| o.path.shown());
    let first = |id: &str, file: &Path| {
        let r = PlanRun::waiting(id, shown_out.clone().unwrap_or_else(|| file.to_path_buf()), &q.pair);
        r.document().into_bytes()
    };
    let line = core::command_line(call.parsed(), &call.world.cwd);
    let args = |_: &str, _: &Path| line.clone();
    let place = out.map(|o| (o.path.as_path(), call.overwrite));
    s.ready()?;
    let st = cli_runs::start(&cfg, &host, cli_runs::Detach { place, stamp: stamp(s), first: &first, args: &args })?;
    let file = shown_out.unwrap_or_else(|| st.file.clone());
    let (file_text, lossy) = core::lossy_os(file.as_os_str());
    let mut run = obj! { "id" => st.id.as_str(), "file" => file_text, "pid" => st.pid, "pid_started" => st.pid_started, "pair" => q.pair.as_str() };
    if lossy {
        run.set("lossy", true);
    }
    Ok(J::result("A background plan of the pair has begun.", vec![("run", run)]))
}

/// `start apply <plan id>`: the apply detached. The plan is read now as apply reads it (gone,
/// damaged, applied or being applied: answered here, before a copy starts; the copy asks again).
fn start_apply(q: &ApplyLine, call: &Call, s: &Services) -> Result<J, Failure> {
    plan_usable(q, s)?;
    let cfg = runs_config(s);
    let host = RunHost { svc: s };
    let out = call.file("--out");
    let shown_out = out.map(|o| o.path.shown());
    let first = |id: &str, file: &Path| {
        let r = RunNow { id: id.into(), file: shown_out.clone().unwrap_or_else(|| file.to_path_buf()), pid: None, pid_started: None, plan: q.plan.clone(), state: cli_runs::RunState::Waiting, phase: "starting", files_done: 0, files_total: 0, bytes_done: 0, bytes_total: 0, current: None, applied: None, error: None };
        r.document().into_bytes()
    };
    let line = core::command_line(call.parsed(), &call.world.cwd);
    let args = |_: &str, _: &Path| line.clone();
    let place = out.map(|o| (o.path.as_path(), call.overwrite));
    s.ready()?;
    let st = cli_runs::start(&cfg, &host, cli_runs::Detach { place, stamp: stamp(s), first: &first, args: &args })?;
    let file = shown_out.unwrap_or_else(|| st.file.clone());
    let (file_text, lossy) = core::lossy_os(file.as_os_str());
    let mut run = obj! { "id" => st.id.as_str(), "file" => file_text, "pid" => st.pid, "pid_started" => st.pid_started, "plan" => q.plan.as_str() };
    if lossy {
        run.set("lossy", true);
    }
    Ok(J::result("A background apply of the plan has begun.", vec![("run", run)]))
}

/// The plan of `q` as apply would take it now, without claiming it: there, sound, not applied, not
/// being applied.
fn plan_usable(q: &ApplyLine, s: &Services) -> Result<(), Failure> {
    let plans = plans_folder(s, false)?.ok_or_else(|| no_plan(&q.plan))?;
    load_plan(&plans, &q.plan, s)?;
    match read_mark(&plans, &q.plan) {
        None => Ok(()),
        Some(m) if m.state == "refused" => Ok(()),
        Some(m) if m.state == "claimed" || (m.state == "started" && m.owner_pid.is_some_and(|pid| (s.alive)(pid, m.owner_started))) => Err(Failure::new("busy", "Another apply of this plan is running, so nothing was synced.").with_state("running")),
        Some(m) => Err(Failure::refused("This plan was applied already (a plan is applied once, history has its record), so nothing was synced; make a new plan.", if m.state == "done" { "done" } else { "interrupted" })),
    }
}

/// The run file saved whole (`cli_runs::save`) and the panic's version kept current.
fn run_save(file: &Path, r: &RunNow) {
    let _ = cli_runs::save(file, r.document().as_bytes());
    if let Ok(mut g) = LIVE_RUN.lock() {
        *g = Some(("apply", r.json()));
    }
}

/// A background plan's run file saved whole, and the panic's version kept current.
fn plan_save(file: &Path, r: &PlanRun) {
    let _ = cli_runs::save(file, r.document().as_bytes());
    if let Ok(mut g) = LIVE_RUN.lock() {
        *g = Some(("plan", r.json()));
    }
}

/// The background copy: `_detached <id> <file> apply <plan id> [...]`. Its own checks first (the
/// plan may have gone or been applied since `start`): a refusal goes back to `start`; then it takes
/// over only the file `start` prepared (`cli_runs::take_over`: a slot and the run's lock), runs
/// apply with its numbers saved into the run file about every second, and a stop asked through
/// `stop` cancels the sync between two files as the window's Cancel does.
fn detached(id: String, file: PathBuf, q: &ApplyLine, s: &Services) -> Outcome<J> {
    let cfg = runs_config(s);
    let host = RunHost { svc: s };
    if let Err(f) = plan_usable(q, s) {
        let r = with_state(cli_runs::Refusal::new(f.code, "The background run did not begin."), f.state);
        cli_runs::refuse_start(&cfg, &id, &r);
        return Outcome::fail(f);
    }
    let c = cli_runs::Child { id: id.clone(), file: file.clone(), command: "apply".into(), rest: Vec::new() };
    let taken = match cli_runs::take_over(&cfg, &host, &c, false) {
        Ok(t) => t,
        Err(f) => return Outcome::fail(f),
    };
    let shown = guard::check_path(&file, &s.cwd, s).map(|k| k.shown()).unwrap_or_else(|_| file.clone());
    let now = Mutex::new(RunNow {
        id: id.clone(),
        file: shown,
        pid: Some(std::process::id()),
        pid_started: cli_runs::own_start(),
        plan: q.plan.clone(),
        state: cli_runs::RunState::Running,
        phase: "planning",
        files_done: 0,
        files_total: 0,
        bytes_done: 0,
        bytes_total: 0,
        current: None,
        applied: None,
        error: None,
    });
    run_save(&file, &now.lock().unwrap_or_else(|e| e.into_inner()));
    #[cfg(feature = "dev-hooks")]
    if std::env::var("VIBESYNC_DEV_PANIC").as_deref() == Ok("detached") {
        panic!("a panic on purpose in a background apply (VIBESYNC_DEV_PANIC)");
    }
    let last_save = Mutex::new(Instant::now());
    let progress = |live: &run::Live| {
        let mut g = now.lock().unwrap_or_else(|e| e.into_inner());
        g.phase = phase_word(live.phase);
        g.files_done = live.files_done;
        g.files_total = live.files_total;
        g.bytes_done = live.bytes_done;
        g.bytes_total = live.bytes_total;
        g.current = current_text(&live.current);
        let mut t = last_save.lock().unwrap_or_else(|e| e.into_inner());
        if t.elapsed() >= Duration::from_millis(RUN_SAVE_MS) {
            *t = Instant::now();
            run_save(&file, &g);
        }
    };
    let stop = || cli_runs::pending(&cfg, &id, "stop");
    let outcome = apply_cmd(q, s, &mut Hooks { progress: Some(&progress), stop: Some(&stop) });
    let brief = outcome.result.as_ref().and_then(|r| {
        let outcome = OUTCOME_VALUES.iter().copied().find(|w| r.get("outcome").and_then(J::as_str) == Some(*w))?;
        let mark = settle_brief(r)?;
        Some(AppliedBrief { outcome, ..mark })
    });
    let stopped_by_ask = brief.as_ref().is_some_and(|b| b.stopped == Some("stopped"));
    let state = if stopped_by_ask {
        cli_runs::RunState::Stopped
    } else if brief.is_some() {
        cli_runs::RunState::Done
    } else {
        cli_runs::RunState::Failed
    };
    {
        let mut g = now.lock().unwrap_or_else(|e| e.into_inner());
        g.state = state;
        g.phase = "ended";
        g.current = None;
        g.applied = brief;
        g.error = outcome.error.as_ref().map(|e| (e.code, e.state));
        run_save(&file, &g);
    }
    cli_runs::finish(&cfg, &id, state);
    drop(taken);
    outcome
}

/// The counts of an apply's result, read back from the result just made (our own value).
fn settle_brief(r: &J) -> Option<AppliedBrief> {
    let n = |o: &J, k: &str| match o.get(k) {
        Some(J::Uint(v)) => Some(*v),
        Some(J::Int(v)) => u64::try_from(*v).ok(),
        _ => None,
    };
    let c = r.get("counts")?;
    let w = r.get("rows")?;
    Some(AppliedBrief {
        outcome: "ok",
        counts: Counts {
            copied_right: n(c, "copied_right")?,
            copied_left: n(c, "copied_left")?,
            removed_left: n(c, "removed_left")?,
            removed_right: n(c, "removed_right")?,
            moved: n(c, "moved")?,
            folders_made: n(c, "folders_made")?,
            folders_removed: n(c, "folders_removed")?,
            bytes: n(c, "bytes")?,
        },
        rows: RowCounts { done: n(w, "done")?, failed: n(w, "failed")?, changed: n(w, "changed")?, left_alone: n(w, "left_alone")?, not_reached: n(w, "not_reached")? },
        state_saved: matches!(r.get("state_saved"), Some(J::Bool(true))),
        stopped: r.get("stopped").and_then(J::as_str).and_then(|t| ["time_limit", "stopped"].into_iter().find(|x| *x == t)),
    })
}

// ---------- background plans: `start plan` on the same run module ----------

/// The totals' keys, in the plan result's order.
const TOTALS_KEYS: [&str; 13] = ["to_right", "to_right_bytes", "to_left", "to_left_bytes", "remove_left", "remove_right", "replace_left", "replace_right", "moves", "keep_both", "conflicts", "same", "skipped"];

/// What a background plan came to (once it ended with a plan, ready or not).
#[derive(Clone, Debug, PartialEq)]
struct Planned {
    plan_id: Option<String>,
    expires: Option<String>,
    ready: bool,
    not_ready: Vec<&'static str>,
    totals: [u64; 13],
    hold: Option<HoldBound>,
    hold_chosen: Option<HoldBound>,
    items_total: u64,
    destructive_total: u64,
}

/// A row of a background plan's run file.
#[derive(Clone, Debug, PartialEq)]
struct RunRow {
    path: String,
    lossy: bool,
    action: &'static str,
    why: &'static str,
    destructive: bool,
}

/// What a background plan's run file says.
#[derive(Clone, Debug, PartialEq)]
struct PlanRun {
    id: String,
    file: PathBuf,
    pid: Option<u32>,
    pid_started: Option<i64>,
    /// The pair as given (at most 256 characters, no control character: `pair_text`).
    pair: String,
    state: cli_runs::RunState,
    /// planning, or ended.
    phase: &'static str,
    listed: u64,
    planned: Option<Planned>,
    items: Vec<RunRow>,
    more: bool,
    error: Option<(&'static str, Option<&'static str>)>,
}

/// The safety stop's numbers as JSON (`hold_json`'s shape).
fn bound_json(h: Option<HoldBound>) -> J {
    match h {
        None => J::Null,
        Some(h) => {
            let side = |x: Option<(u64, u64)>| x.map_or(J::Null, |(removed, replaced)| obj! { "removed" => removed, "replaced" => replaced });
            obj! { "left" => side(h.left), "right" => side(h.right) }
        }
    }
}

/// A whole number of our own JSON value.
fn uint_of(v: Option<&J>) -> Option<u64> {
    match v {
        Some(J::Uint(n)) => Some(*n),
        Some(J::Int(n)) => u64::try_from(*n).ok(),
        _ => None,
    }
}

/// The safety stop's numbers read back from our own plan result (`hold_json`'s shape).
fn bound_of(v: Option<&J>) -> Option<Option<HoldBound>> {
    let side = |x: Option<&J>| -> Option<Option<(u64, u64)>> {
        match x {
            Some(J::Null) => Some(None),
            Some(o) => Some(Some((uint_of(o.get("removed"))?, uint_of(o.get("replaced"))?))),
            None => None,
        }
    };
    match v? {
        J::Null => Some(None),
        o => Some(Some(HoldBound { left: side(o.get("left"))?, right: side(o.get("right"))? })),
    }
}

/// The safety stop's numbers from a run file (each one checked).
fn bound_from(v: &serde_json::Value) -> Option<Option<HoldBound>> {
    use serde_json::Value as V;
    let side = |x: Option<&V>| -> Option<Option<(u64, u64)>> {
        match x? {
            V::Null => Some(None),
            o => Some(Some((o.get("removed")?.as_u64()?, o.get("replaced")?.as_u64()?))),
        }
    };
    match v {
        V::Null => Some(None),
        o => Some(Some(HoldBound { left: side(o.get("left"))?, right: side(o.get("right"))? })),
    }
}

impl PlanRun {
    fn waiting(id: &str, file: PathBuf, pair: &str) -> PlanRun {
        PlanRun { id: id.into(), file, pid: None, pid_started: None, pair: pair.into(), state: cli_runs::RunState::Waiting, phase: "planning", listed: 0, planned: None, items: Vec::new(), more: false, error: None }
    }

    /// Numbers only: a summary rebuilt from a file names nothing from it.
    fn summary(&self) -> String {
        use crate::format::count;
        match (self.state, &self.planned) {
            (cli_runs::RunState::Failed, _) => PLAN_FAILED.to_string(),
            (cli_runs::RunState::Stopped, _) => "The background plan was stopped before it was done; nothing was planned.".to_string(),
            (_, Some(p)) => {
                let t = &p.totals;
                let head = format!("The background plan has ended: {} to copy right, {} to copy left, {} to remove, {} to move", count(t[0]), count(t[2]), count(t[4] + t[5]), count(t[8]));
                if p.ready { format!("{head}; ready: apply takes its plan_id.") } else { format!("{head}; not ready ({}).", p.not_ready.join(", ")) }
            }
            (cli_runs::RunState::Waiting, _) => "The background plan is about to begin.".to_string(),
            (cli_runs::RunState::Done, None) => "The background plan has ended without a plan; error says why.".to_string(),
            _ => format!("The background plan is listing both folders: {} entries so far.", count(self.listed)),
        }
    }

    fn json(&self) -> J {
        let (file, lossy) = core::lossy_os(self.file.as_os_str());
        let mut run = obj! { "id" => self.id.clone(), "file" => file, "pid" => self.pid, "pid_started" => self.pid_started, "pair" => self.pair.clone() };
        if lossy {
            run.set("lossy", true);
        }
        let planned = self.planned.as_ref().map_or(J::Null, |p| {
            let totals = J::Obj(TOTALS_KEYS.iter().zip(p.totals).map(|(k, v)| (k.to_string(), J::from(v))).collect());
            obj! {
                "plan_id" => p.plan_id.clone(), "expires" => p.expires.clone(), "ready" => p.ready,
                "not_ready" => p.not_ready.iter().map(|w| J::from(*w)).collect::<Vec<J>>(),
                "totals" => totals, "hold" => bound_json(p.hold), "hold_chosen" => bound_json(p.hold_chosen),
                "items_total" => p.items_total, "destructive_total" => p.destructive_total,
            }
        });
        let items: Vec<J> = self
            .items
            .iter()
            .map(|r| {
                let mut o = obj! { "path" => r.path.clone() };
                if r.lossy {
                    o.set("lossy", true);
                }
                o.set("action", r.action);
                o.set("why", r.why);
                o.set("destructive", r.destructive);
                o
            })
            .collect();
        J::result(
            self.summary(),
            vec![
                ("command", J::from("plan")),
                ("state", J::from(self.state.word())),
                ("run", run),
                ("phase", J::from(self.phase)),
                ("listed", J::from(self.listed)),
                ("planned", planned),
                ("items", J::Arr(items)),
                ("more", J::from(self.more)),
            ],
        )
    }

    fn document(&self) -> String {
        let f = self.error.map(|(code, st)| {
            let mut f = Failure::new(code, plan_run_message(code));
            f.state = st;
            f
        });
        run_document("plan", &self.json(), f.as_ref())
    }

    /// A run file's result, rebuilt from its typed fields (each one judged); None when it is not a
    /// VibeSync plan's document.
    fn from_value(doc: &serde_json::Value, cfg: &cli_runs::Config) -> Option<PlanRun> {
        use serde_json::Value as V;
        if doc.get("app")?.as_str()? != "vibesync" || doc.get("command")?.as_str()? != "plan" {
            return None;
        }
        let r = doc.get("result")?;
        let state = cfg.state(r.get("state")?.as_str()?)?;
        let m = r.get("run")?;
        let text_ok = |t: &str, cap: usize| t.chars().count() <= cap && !t.chars().any(|c| c < ' ');
        let pair = m.get("pair")?.as_str().filter(|t| !t.is_empty() && text_ok(t, TEXT_CAP))?.to_string();
        let planned = match r.get("planned")? {
            V::Null => None,
            p => {
                let t = p.get("totals")?;
                let mut totals = [0u64; 13];
                for (k, key) in TOTALS_KEYS.iter().enumerate() {
                    totals[k] = t.get(*key)?.as_u64()?;
                }
                Some(Planned {
                    plan_id: match p.get("plan_id")? {
                        V::Null => None,
                        V::String(x) if is_plan_id(x) => Some(x.clone()),
                        _ => return None,
                    },
                    expires: match p.get("expires")? {
                        V::Null => None,
                        V::String(x) if x.len() <= 40 && x.bytes().all(|b| b.is_ascii_digit() || b"-:+TZ.".contains(&b)) => Some(x.clone()),
                        _ => return None,
                    },
                    ready: p.get("ready")?.as_bool()?,
                    not_ready: p.get("not_ready")?.as_array()?.iter().map(|w| NOT_READY_VALUES.iter().copied().find(|x| Some(*x) == w.as_str())).collect::<Option<Vec<_>>>()?,
                    totals,
                    hold: bound_from(p.get("hold")?)?,
                    hold_chosen: bound_from(p.get("hold_chosen")?)?,
                    items_total: p.get("items_total")?.as_u64()?,
                    destructive_total: p.get("destructive_total")?.as_u64()?,
                })
            }
        };
        let items = r
            .get("items")?
            .as_array()?
            .iter()
            .take(RUN_ROWS)
            .map(|i| {
                Some(RunRow {
                    path: i.get("path")?.as_str().filter(|t| text_ok(t, RUN_PATH_CAP))?.to_string(),
                    lossy: match i.get("lossy") {
                        None => false,
                        Some(b) => b.as_bool()?,
                    },
                    action: ACTION_VALUES.iter().copied().find(|x| Some(*x) == i.get("action").and_then(V::as_str))?,
                    why: WHY_VALUES.iter().copied().find(|x| Some(*x) == i.get("why").and_then(V::as_str))?,
                    destructive: i.get("destructive")?.as_bool()?,
                })
            })
            .collect::<Option<Vec<_>>>()?;
        let error = match doc.get("error") {
            None => None,
            Some(e) => {
                let code = ["partial", "io", "internal", "refused", "busy", "not_found", "changed", "usage"].into_iter().find(|c| e.get("code").and_then(V::as_str) == Some(*c))?;
                let st = match e.get("state") {
                    None => None,
                    Some(x) => Some(core::declared_state(&APP, x.as_str()?)?),
                };
                Some((code, st))
            }
        };
        Some(PlanRun {
            id: m.get("id")?.as_str().filter(|x| cli_runs::is_id(x))?.to_string(),
            file: PathBuf::from(m.get("file")?.as_str()?),
            pid: match m.get("pid")? {
                V::Null => None,
                x => Some(u32::try_from(x.as_u64()?).ok()?),
            },
            pid_started: match m.get("pid_started")? {
                V::Null => None,
                x => Some(x.as_i64()?),
            },
            pair,
            state,
            phase: ["planning", "ended"].into_iter().find(|x| Some(*x) == r.get("phase").and_then(V::as_str))?,
            listed: r.get("listed")?.as_u64()?,
            planned,
            items,
            more: r.get("more")?.as_bool()?,
            error,
        })
    }
}

/// A background plan's error, in our own fixed words.
fn plan_run_message(code: &str) -> &'static str {
    match code {
        "partial" => "The background plan stopped before it was done; nothing was planned.",
        "internal" => "The background plan failed.",
        "io" => "The background plan did not finish.",
        _ => "The background plan did not do what was asked.",
    }
}

/// What a plan's result came to, for its run file (our own value, read back): its plan, and its
/// rows (destructive first, as listed) at most `RUN_ROWS`, the file kept under `RUN_FILE_CAP`.
fn planned_of(r: &J) -> Option<(Planned, Vec<RunRow>, bool)> {
    let t = r.get("totals")?;
    let mut totals = [0u64; 13];
    for (k, key) in TOTALS_KEYS.iter().enumerate() {
        totals[k] = uint_of(t.get(key))?;
    }
    let words = |v: Option<&J>| -> Option<Vec<&'static str>> {
        match v? {
            J::Arr(a) => a.iter().map(|w| NOT_READY_VALUES.iter().copied().find(|x| Some(*x) == w.as_str())).collect(),
            _ => None,
        }
    };
    let text = |v: Option<&J>| v.and_then(J::as_str).map(str::to_string);
    let planned = Planned {
        plan_id: text(r.get("plan_id")),
        expires: text(r.get("expires")),
        ready: matches!(r.get("ready"), Some(J::Bool(true))),
        not_ready: words(r.get("not_ready"))?,
        totals,
        hold: bound_of(r.get("hold"))?,
        hold_chosen: bound_of(r.get("hold_chosen"))?,
        items_total: uint_of(r.get("items_total"))?,
        destructive_total: uint_of(r.get("destructive_total"))?,
    };
    let mut rows = Vec::new();
    let mut bytes = 0usize;
    let mut more = matches!(r.get("more"), Some(J::Bool(true)));
    if let Some(J::Arr(items)) = r.get("items") {
        for i in items {
            let Some(path) = i.get("path").and_then(J::as_str) else { continue };
            // A file kept under its cap, every character counted as written escaped (\uXXXX): the
            // rest is `more` (the plan file binds every row).
            bytes += path.len() * 6 + 96;
            if rows.len() >= RUN_ROWS || bytes > (RUN_FILE_CAP as usize) / 2 {
                more = true;
                break;
            }
            let (Some(action), Some(why)) = (ACTION_VALUES.iter().copied().find(|x| i.get("action").and_then(J::as_str) == Some(*x)), WHY_VALUES.iter().copied().find(|x| i.get("why").and_then(J::as_str) == Some(*x))) else { continue };
            rows.push(RunRow { path: path.chars().take(RUN_PATH_CAP).map(|c| if c < ' ' { '?' } else { c }).collect(), lossy: matches!(i.get("lossy"), Some(J::Bool(true))), action, why, destructive: matches!(i.get("destructive"), Some(J::Bool(true))) });
        }
    }
    Some((planned, rows, more))
}

/// The background copy of `start plan`: `_detached <id> <file> plan <pair> [...]`. It takes over
/// only the file `start` prepared (`cli_runs::take_over`), plans as `plan` does with the entries
/// listed so far saved about every second, and a stop asked through `stop` ends the listing
/// (nothing planned). A ready plan is saved under its plan_id as a foreground plan's is.
fn detached_plan(id: String, file: PathBuf, q: &PlanLine, s: &Services, call: &Call) -> Outcome<J> {
    let cfg = runs_config(s);
    let host = RunHost { svc: s };
    let c = cli_runs::Child { id: id.clone(), file: file.clone(), command: "plan".into(), rest: Vec::new() };
    let taken = match cli_runs::take_over(&cfg, &host, &c, false) {
        Ok(t) => t,
        Err(f) => return Outcome::fail(f),
    };
    let shown = guard::check_path(&file, &s.cwd, s).map(|k| k.shown()).unwrap_or_else(|_| file.clone());
    let now = Mutex::new(PlanRun { pid: Some(std::process::id()), pid_started: cli_runs::own_start(), state: cli_runs::RunState::Running, ..PlanRun::waiting(&id, shown, &q.pair) });
    plan_save(&file, &now.lock().unwrap_or_else(|e| e.into_inner()));
    #[cfg(feature = "dev-hooks")]
    if std::env::var("VIBESYNC_DEV_PANIC").as_deref() == Ok("detached") {
        panic!("a panic on purpose in a background plan (VIBESYNC_DEV_PANIC)");
    }
    let mut bounds = Bounds::new(q.max, q.entries, s);
    let (cfg2, id2) = (cfg.clone(), id.clone());
    bounds.asked = Some(Box::new(move || cli_runs::pending(&cfg2, &id2, "stop")));
    let finished = std::sync::atomic::AtomicBool::new(false);
    let outcome = std::thread::scope(|sc| {
        sc.spawn(|| {
            while !finished.load(Ordering::Relaxed) {
                for _ in 0..(RUN_SAVE_MS / LOOK_MS) {
                    if finished.load(Ordering::Relaxed) {
                        return;
                    }
                    std::thread::sleep(Duration::from_millis(LOOK_MS));
                }
                let mut g = now.lock().unwrap_or_else(|e| e.into_inner());
                g.listed = bounds.listed();
                plan_save(&file, &g);
            }
        });
        let o = plan_cmd(q, s, call, &bounds);
        finished.store(true, Ordering::Relaxed);
        o
    });
    let stopped = bounds.cut() == Some(Cut::Stopped);
    let planned = outcome.result.as_ref().and_then(planned_of);
    let state = match (&planned, stopped) {
        (Some(_), _) => cli_runs::RunState::Done,
        (None, true) => cli_runs::RunState::Stopped,
        (None, false) => cli_runs::RunState::Failed,
    };
    {
        let mut g = now.lock().unwrap_or_else(|e| e.into_inner());
        g.state = state;
        g.phase = "ended";
        g.listed = bounds.listed();
        if let Some((p, rows, more)) = planned {
            g.planned = Some(p);
            g.items = rows;
            g.more = more;
        }
        g.error = outcome.error.as_ref().map(|e| (e.code, e.state));
        plan_save(&file, &g);
    }
    cli_runs::finish(&cfg, &id, state);
    drop(taken);
    outcome
}

/// A background run read back: an apply's or a plan's.
enum AnyRun {
    Apply(RunNow),
    Plan(PlanRun),
}

impl AnyRun {
    fn from_value(doc: &serde_json::Value, cfg: &cli_runs::Config) -> Option<AnyRun> {
        match doc.get("command").and_then(serde_json::Value::as_str) {
            Some("plan") => PlanRun::from_value(doc, cfg).map(AnyRun::Plan),
            _ => RunNow::from_value(doc, cfg).map(AnyRun::Apply),
        }
    }

    fn id(&self) -> &str {
        match self {
            AnyRun::Apply(r) => &r.id,
            AnyRun::Plan(r) => &r.id,
        }
    }

    fn set_file(&mut self, f: PathBuf) {
        match self {
            AnyRun::Apply(r) => r.file = f,
            AnyRun::Plan(r) => r.file = f,
        }
    }

    fn json(&self) -> J {
        match self {
            AnyRun::Apply(r) => r.json(),
            AnyRun::Plan(r) => r.json(),
        }
    }

    fn summary(&self) -> String {
        match self {
            AnyRun::Apply(r) => r.summary(),
            AnyRun::Plan(r) => r.summary(),
        }
    }

    fn state(&self) -> cli_runs::RunState {
        match self {
            AnyRun::Apply(r) => r.state,
            AnyRun::Plan(r) => r.state,
        }
    }

    fn error(&self) -> Option<(&'static str, Option<&'static str>, &'static str)> {
        match self {
            AnyRun::Apply(r) => r.error.map(|(c, s)| (c, s, run_error_message(c))),
            AnyRun::Plan(r) => r.error.map(|(c, s)| (c, s, plan_run_message(c))),
        }
    }

    /// The command, and the plan (apply) or the pair (plan), for `runs`.
    fn what(&self) -> (&'static str, &'static str, String) {
        match self {
            AnyRun::Apply(r) => ("apply", "plan", r.plan.clone()),
            AnyRun::Plan(r) => ("plan", "pair", r.pair.clone()),
        }
    }
}

/// A run whose copy is gone (killed, or ended by a crash the panic hook could not mark), settled
/// (`cli_runs::settle`: only once no copy holds the run's lock): its file rewritten from its
/// own typed fields with state failed and error io `ended_unfinished`; its apply's record is
/// settled too (`settle_orphans`). None when it could not be.
fn settle_dead(cfg: &cli_runs::Config, host: &RunHost, id: &str) -> Option<cli_runs::Settle> {
    let plan: Mutex<Option<String>> = Mutex::new(None);
    let rewrite = |rf: &cli_runs::RunFile| -> cli_runs::Settled {
        match AnyRun::from_value(&rf.doc, cfg).filter(|r| r.id() == id)? {
            AnyRun::Apply(mut r) => {
                *plan.lock().unwrap_or_else(|e| e.into_inner()) = Some(r.plan.clone());
                r.state = cli_runs::RunState::Failed;
                r.phase = "ended";
                r.current = None;
                r.error = Some(("io", Some("ended_unfinished")));
                Some((cli_runs::RunState::Failed, r.document().into_bytes()))
            }
            // A plan changes nothing: only its file is settled.
            AnyRun::Plan(mut r) => {
                r.state = cli_runs::RunState::Failed;
                r.phase = "ended";
                r.error = Some(("io", Some("ended_unfinished")));
                Some((cli_runs::RunState::Failed, r.document().into_bytes()))
            }
        }
    };
    let out = cli_runs::settle(cfg, host, id, &rewrite).ok();
    if let Some(p) = plan.into_inner().unwrap_or_else(|e| e.into_inner()) {
        settle_orphans(host.svc, Some(&p));
    }
    out
}

fn not_run_file(p: &Path) -> Failure {
    Failure::refused("That is not a VibeSync run file.", "not_run_file").with_path(p)
}

fn status_cmd(arg: &OsStr, s: &Services) -> Result<J, Failure> {
    let cfg = runs_config(s);
    let host = RunHost { svc: s };
    let mut st = cli_runs::status(&cfg, &host, arg)?;
    let mut settled = false;
    if st.stale()
        && st.run.pid.is_some()
        && let cli_runs::Source::Id(id) = &st.source
        && matches!(settle_dead(&cfg, &host, id), Some(cli_runs::Settle::Rewritten(_)))
    {
        settled = true;
        st = cli_runs::status(&cfg, &host, arg)?;
    }
    let file = if st.source == cli_runs::Source::File { st.file.clone() } else { guard::check_path(&st.file, &s.cwd, s).map(|c| c.shown()).unwrap_or_else(|_| st.file.clone()) };
    let mut r = AnyRun::from_value(&st.run.doc, &cfg).ok_or_else(|| not_run_file(&file))?;
    r.set_file(file);
    let mut result = r.json();
    if let Some((code, err_state, message)) = r.error() {
        let mut e = obj! { "code" => code, "message" => message };
        if let Some(sw) = err_state {
            e.set("state", sw);
        }
        result.set("error", e);
    }
    if st.stale() {
        result.set("stale", true);
    }
    if st.run.going {
        result.set("quiet_ms", st.run.quiet_ms());
    }
    if st.source == cli_runs::Source::File {
        result.set("source", J::from("file"));
    }
    if settled {
        result.set("settled", true);
    }
    Ok(result)
}

fn stop_said(ended: Option<&str>) -> String {
    match ended {
        Some(w) => format!("The run has ended: {w}."),
        None => "The run has ended.".to_string(),
    }
}

fn stop_cmd(id: &str, s: &Services) -> Outcome<J> {
    let (cfg, host) = (runs_config(s), RunHost { svc: s });
    match cli_runs::stop(&cfg, &host, id) {
        Err(f) if f.state == Some("gone") => match settle_dead(&cfg, &host, id) {
            Some(cli_runs::Settle::Rewritten(st) | cli_runs::Settle::Ended(st)) => Outcome::ok(J::result(stop_said(Some(st.word())), vec![("id", J::from(id)), ("state", J::from(st.word())), ("settled", J::from(true))])),
            _ => Outcome::fail(f),
        },
        Err(f) => Outcome::fail(f),
        Ok(cli_runs::Asked::Answer(state)) => {
            let state = cfg.state(&state).map(cli_runs::RunState::word);
            Outcome::ok(J::result(stop_said(state), vec![("id", J::from(id)), ("state", J::from(state))]))
        }
        Ok(cli_runs::Asked::Ended(st)) => Outcome::ok(J::result(stop_said(Some(st.word())), vec![("id", J::from(id)), ("state", J::from(st.word()))])),
        Ok(cli_runs::Asked::NoAnswer { state, quiet_ms }) => Outcome {
            result: Some(J::result("The run was asked to stop and has not finished yet.", vec![("id", J::from(id)), ("state", J::from(state.map(cli_runs::RunState::word))), ("quiet_ms", J::from(quiet_ms))])),
            error: Some(Failure::new("busy", "The run was asked to stop and has not finished within 10 seconds.").with_state("not_finished")),
        },
    }
}

/// The runs, newest first. A runs folder refused (a link at it or at the data folder, a share, ...)
/// is that refusal, never "no runs"; one that is simply not there is no runs.
fn runs_cmd(limit: usize, s: &Services) -> Result<J, Failure> {
    let cfg = runs_config(s);
    let host = RunHost { svc: s };
    let mut going = 0;
    let listing = cli_runs::list_checked(&cfg, &host, limit, |id, file, run, held| {
        let rewritten = run.stale(held) && run.pid.is_some() && matches!(settle_dead(&cfg, &host, id), Some(cli_runs::Settle::Rewritten(_)));
        let run = if rewritten { cli_runs::read_run(&cfg, &host, file).ok()? } else { run };
        let stale = run.stale(cli_runs::held(&cfg, id));
        let r = AnyRun::from_value(&run.doc, &cfg).filter(|r| r.id() == id)?;
        going += usize::from(run.going && !stale);
        let shown = guard::check_path(file, &s.cwd, s).map(|c| c.shown()).unwrap_or_else(|_| file.to_path_buf());
        let (command, key, value) = r.what();
        let mut o = obj! { "id" => id, "file" => core::lossy_os(shown.as_os_str()).0, "command" => command, "state" => r.state().word(), "stale" => stale };
        o.set(key, value);
        o.set("summary", r.summary());
        Some(o)
    })?;
    Ok(runs_result(listing, going))
}

/// `runs`' result from the listing, the family's words for an ordinary one. A listing that was
/// `cut` (the runs folder held more entries than one listing reads) saw only some of the runs:
/// its count is at least that many, and the runs it did not read may be newer, so the summary
/// claims neither "no runs" nor "the newest" nor an exact count.
fn runs_result(listing: cli_runs::Listing<J>, going: usize) -> J {
    let (seen, skipped, listed, cut) = (listing.total, listing.skipped, listing.rows.len(), listing.cut);
    let runs = seen.saturating_sub(skipped);
    let summary = if !cut {
        core::runs_summary(&APP, seen, skipped, listed, going)
    } else {
        let skipped_text = match skipped {
            0 => String::new(),
            1 => format!(", 1 file skipped (not a {} run file)", APP.title),
            k => format!(", {k} files skipped (not {} run files)", APP.title),
        };
        const CUT: &str = "the runs folder holds more entries than one listing reads";
        match (runs, listed, skipped) {
            (0, _, 0) => "The runs folder holds more entries than one listing reads, and none of those read is a run.".to_string(),
            (_, 0, _) => format!("No runs listed{skipped_text}; {CUT}."),
            (n, l, _) => format!("At least {n} run{}; {CUT}, so the {l} listed may not be the newest, {going} of them going on{skipped_text}.", if n == 1 { "" } else { "s" }),
        }
    };
    J::result(summary, vec![("runs", J::Arr(listing.rows)), ("runs_total", J::from(runs)), ("cut", J::from(cut)), ("more", J::from(listing.more)), ("skipped", J::from(skipped))])
}
