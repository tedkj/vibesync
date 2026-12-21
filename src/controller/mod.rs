//! The window's brain. It lives on the UI thread and owns every decision; the .slint files only
//! lay out and draw. Slow work (comparing, syncing, looking at folders) runs on worker threads
//! and comes back as messages through one channel: the app wakes the event loop for each, the
//! window tests drain it themselves (`settle`).
//!
//! This file: the pairs, compare and sync, the header, banners, toasts. `table` is the preview
//! (its model, filter, selection, the action menu, keys); `form` is the pair dialog.

mod form;
mod table;

use crate::check::{Dot, Fetched, Local, Release, Rows};
use crate::exclude::fold;
use crate::format::{self, bytes, count, files};
use crate::pair::{self, Change, Flushed, Last, Outcome, Pair, Pairs};
use crate::plan::{Compare, Mode, Side};
use crate::run::{self, Compared, Control, Live, Outcomes, Phase, Report};
use crate::time::Zone;
use crate::{AppWindow, Banner, CheckDot, CheckRow, PairRow, Prefs, Theme, ToastItem, ToastKind, prefs};
use slint::{ComponentHandle, Model, ModelRc, SharedString, Timer, TimerMode, VecModel, Weak};
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, TryRecvError, channel};
use std::time::Duration;

pub use table::SyncModel;

/// What the app asks of Windows (the tests answer with a fake).
pub trait Shell {
    /// A folder picker; `done` (on any thread) hears the choice.
    fn pick_folder(&self, title: &str, start: Option<PathBuf>, done: Box<dyn FnOnce(Option<PathBuf>) + Send>);
    /// Explorer at a folder.
    fn reveal(&self, path: &Path) -> Result<(), String>;
}

/// A test hook: called by every sync before each of its steps, with the step's path.
pub type StepHook = Arc<dyn Fn(&str) + Send + Sync>;

pub struct Env {
    /// %APPDATA%\com.tedkj.vibesync (pairs.json, prefs.json).
    pub config: PathBuf,
    /// %LOCALAPPDATA%\com.tedkj.vibesync (per pair: state, last result, lock).
    pub local: PathBuf,
    pub zone: Arc<dyn Zone + Send + Sync>,
    pub clock: Rc<dyn Fn() -> i64>,
    pub shell: Rc<dyn Shell>,
    /// Called by workers (any thread) when they have sent something: get `pump` to run.
    pub wake: Arc<dyn Fn() + Send + Sync>,
    /// Tests only (None in the app): called by every sync before each of its steps.
    pub step_hook: Option<StepHook>,
    /// A web page in the browser (About's link).
    pub open_url: Box<dyn Fn(&str)>,
    /// The install check's offline half, on its worker: this copy's files, their signatures and
    /// hashes (`trust::inspect_from`; true: installed, so the uninstaller too).
    pub inspect: Fetcher<bool, Local>,
    /// The install check's online half, on its worker: the release list at a path on the site,
    /// waited for at most `release.wait`. Only `main` hands in the real one (the exe's
    /// `net::fetch_release_list`, in no test build); the tests hand in fakes.
    pub fetch: Fetcher<str, Fetched>,
    /// What the check holds the list to: the app, its version, the list's key, the code signer.
    pub release: Release,
    /// Installed, or a portable copy (and whether its folder can be written).
    pub place: crate::portable::Mode,
    /// The other place the app's folders could be (installed or portable): never a side either.
    pub also: Vec<PathBuf>,
}

/// What a portable copy still leaves on the PC: the chip's tip says it.
const PORTABLE_TRACE: &str = "Nothing goes to this PC's profile or registry but the files you sync, and Windows still records that a program ran (Prefetch, recent-programs lists) and the folders you pick.";

/// A portable copy in a folder it cannot write to: said once at start, and Sync stays off (a
/// sync needs its pair's lock and record on disk).
const READ_ONLY: &str = "Portable, read-only: settings and pairs will not be kept, and pairs can't be synced from here.";

/// A blocking call the check's worker makes.
pub type Fetcher<A, R> = Arc<dyn Fn(&A) -> R + Send + Sync>;

/// How often the window looks whether a running check has its answer.
const CHECK_POLL_MS: u64 = 50;

/// `fetch` on a thread of its own, waited for at most `deadline` (FETCH_DEADLINE):
/// past it the answer is `TimedOut`, whatever the site or a proxy is doing, and the thread is
/// left to end by itself (the real fetcher's read loop stops at the same deadline, and WinHTTP's
/// own timeouts bound each step); its late answer goes nowhere.
fn fetch_within(fetch: Fetcher<str, Fetched>, path: String, deadline: Duration) -> Fetched {
    let (tx, rx) = channel();
    std::thread::spawn(move || {
        let _ = tx.send(fetch(&path));
    });
    match rx.recv_timeout(deadline) {
        Ok(f) => f,
        Err(RecvTimeoutError::Timeout) => Fetched::TimedOut,
        Err(RecvTimeoutError::Disconnected) => Fetched::Failed("the fetch stopped before it answered".into()),
    }
}

/// About's install check: its number (an answer for another one does nothing), and while it
/// runs, where its answer comes from.
#[derive(Default)]
struct Check {
    check_seq: u64,
    check_rx: Option<Receiver<(u64, Rows)>>,
}

pub(crate) enum Msg {
    Compared { seq: u64, result: Box<Result<Compared, String>> },
    Synced { seq: u64, report: Report },
    Probed { seq: u64, probe: pair::Probe },
    Picked { what: Pick, path: Option<PathBuf> },
    /// Show old versions: the folders that are there.
    Revealed { seq: u64, found: Vec<PathBuf> },
    /// What a save of the staged pair changes came to (one message per save started).
    PairsSaved(Flushed),
}

#[derive(Clone, Copy)]
pub(crate) enum Pick {
    /// The empty state's two buttons.
    Empty(Side),
    /// The pair dialog's Browse.
    Form(Side),
}

pub(crate) enum Work {
    Idle,
    Comparing { seq: u64, ctl: Arc<Control> },
    /// `pair`: the pair as this sync runs it (its result is of these folders).
    Syncing { seq: u64, ctl: Arc<Control>, pair: Box<Pair> },
}

/// A question waiting for its answer.
pub(crate) enum Confirm {
    SyncAnyway,
    RemovePair(String),
}

pub struct App {
    pub(crate) ui: Weak<AppWindow>,
    pub(crate) me: std::rc::Weak<App>,
    pub(crate) env: Env,
    pub prefs: prefs::Store<Prefs>,
    /// pairs.json: the window's pair changes are staged there and saved off the UI thread.
    store: Arc<Pairs>,
    /// The pair saves: how many run, which changes landed, what waits for that.
    saves: RefCell<PairSaves>,
    /// Tries the staged pair changes again while a save failed (`PAIRS_RETRY`).
    retry: Timer,
    pub(crate) pairs: RefCell<Vec<Pair>>,
    pub(crate) lasts: RefCell<HashMap<String, Last>>,
    /// Pairs whose last.json is there but could not be read (and why): their last result is
    /// unknown, said so in the list, read again when the list changes or the pair is picked.
    pub(crate) last_unread: RefCell<HashMap<String, String>>,
    pub(crate) selected: RefCell<Option<String>>,
    pub(crate) work: RefCell<Work>,
    pub(crate) view: Rc<RefCell<table::TableView>>,
    pub(crate) model: Rc<SyncModel>,
    /// A compare that failed (said in the table instead of rows).
    pub(crate) error: RefCell<Option<String>>,
    pub(crate) form: RefCell<form::FormState>,
    /// The prefs as this window sees them (its changes taken at once); the store puts each
    /// change onto the file as it is right before each write.
    pub(crate) own_prefs: RefCell<Prefs>,
    /// The window was asked to close during a sync: it closes once the sync has stopped.
    pub(crate) closing: Cell<bool>,
    pub(crate) confirm: RefCell<Option<Confirm>>,
    /// The empty state's picks so far.
    pub(crate) picks: RefCell<(Option<PathBuf>, Option<PathBuf>)>,
    pub(crate) toasts: RefCell<Vec<(i32, String, ToastKind)>>,
    toast_seq: Cell<i32>,
    /// The toasts that go by themselves: id -> (the newest timer's number, its full time).
    toast_time: RefCell<HashMap<i32, (u64, u64)>>,
    pub(crate) note: RefCell<String>,
    note_timer: RefCell<Option<Timer>>,
    /// The live beat while something runs (workers do not wake the UI for every file).
    beat: Timer,
    tx: Sender<Msg>,
    rx: Receiver<Msg>,
    seq: Cell<u64>,
    /// Looks at folders whose answers are awaited (for the tests' settling). One that a newer
    /// look replaced is not awaited any more, though its thread may still be stuck on a dead
    /// share for its ~20 s.
    pub(crate) awaited: RefCell<std::collections::HashSet<u64>>,
    reveal_wait: Cell<u64>,
    check: RefCell<Check>,
    check_rows: Rc<VecModel<CheckRow>>,
    check_timer: Timer,
}

/// The window's pair saves (`change_pairs`, `pairs_saved`).
#[derive(Default)]
struct PairSaves {
    /// Saves started whose answer has not been taken in yet.
    running: u32,
    /// Changes staged and changes saved so far: change `n` (counted from 1) is in the file once
    /// `saved >= n` (saves take the staged changes oldest first).
    staged: u64,
    saved: u64,
    /// The newest list a save wrote, shown once no save runs (`show_saved`).
    latest: Option<Vec<Pair>>,
    /// A failed save was said and none has landed since: the list says which pairs are not saved
    /// yet, and the next save that lands says so.
    failed: bool,
    /// Status lines said once their change is saved ("Saved Photos.").
    notes: Vec<(u64, String)>,
}

/// How often staged pair changes are tried again after a save failed.
const PAIRS_RETRY: Duration = Duration::from_secs(30);

/// The start of the toast a failed pair save shows (taken away once a save lands).
const PAIRS_NOT_SAVED: &str = "The list of pairs could not be";

/// SyncRow.action numbers (ui/types.slint).
pub(crate) fn action_code(a: crate::plan::Action) -> i32 {
    use crate::plan::Action::*;
    match a {
        Same => 0,
        CopyRight => 1,
        CopyLeft => 2,
        RemoveLeft => 3,
        RemoveRight => 4,
        MoveRight => 5,
        MoveLeft => 6,
        KeepBoth => 7,
        Skip => 8,
    }
}

pub(crate) fn mode_index(m: Mode) -> i32 {
    match m {
        Mode::TwoWay => 0,
        Mode::Mirror => 1,
        Mode::Update => 2,
    }
}

pub(crate) fn mode_of(i: i32) -> Mode {
    match i {
        1 => Mode::Mirror,
        2 => Mode::Update,
        _ => Mode::TwoWay,
    }
}

impl App {
    pub fn new(ui: &AppWindow, env: Env, prefs: prefs::Store<Prefs>) -> Rc<App> {
        let (tx, rx) = channel();
        let file = env.config.join("pairs.json");
        let store = Arc::new(match &env.place {
            crate::portable::Mode::Installed => Pairs::new(file),
            m => Pairs::portable(file, m.dir().and_then(crate::portable::drive_of), m.read_only()),
        });
        let view = Rc::new(RefCell::new(table::TableView::new(env.zone.clone())));
        let model = Rc::new(SyncModel::new(view.clone()));
        let own = prefs.load();
        prefs.set_waker(env.wake.clone());
        let app = Rc::new_cyclic(|me| App {
            ui: ui.as_weak(),
            me: me.clone(),
            env,
            prefs,
            store,
            saves: RefCell::default(),
            retry: Timer::default(),
            pairs: RefCell::default(),
            lasts: RefCell::default(),
            last_unread: RefCell::default(),
            selected: RefCell::default(),
            work: RefCell::new(Work::Idle),
            view,
            model,
            error: RefCell::default(),
            form: RefCell::default(),
            own_prefs: RefCell::new(own),
            closing: Cell::new(false),
            confirm: RefCell::default(),
            picks: RefCell::default(),
            toasts: RefCell::default(),
            toast_seq: Cell::new(0),
            toast_time: RefCell::default(),
            note: RefCell::default(),
            note_timer: RefCell::default(),
            beat: Timer::default(),
            tx,
            rx,
            seq: Cell::new(0),
            awaited: RefCell::default(),
            reveal_wait: Cell::new(0),
            check: RefCell::default(),
            check_rows: Rc::new(VecModel::default()),
            check_timer: Timer::default(),
        });
        app.wire(ui);
        ui.set_check_rows(ModelRc::from(app.check_rows.clone()));
        app.show_rows(&Rows::idle());
        // About's version line, the Portable chip and its tip.
        let bits = if cfg!(target_pointer_width = "64") { "64-bit" } else { "32-bit" };
        let how = if app.env.place.portable() { "portable" } else { "installed for you" };
        ui.set_about_line(SharedString::from(format!("version {} · {bits} · {how}", crate::VERSION)));
        ui.set_portable(app.env.place.portable());
        let data = app.env.place.dir().map(|d| crate::format::shown(&d.join(crate::portable::DATA).to_string_lossy())).unwrap_or_default();
        ui.set_portable_tip(SharedString::from(match &app.env.place {
            crate::portable::Mode::Portable { .. } => format!("Settings and pairs are kept in {data}. {PORTABLE_TRACE}"),
            // A link at one of the data folder's names is said as the reason: the folder itself may
            // be writable. VibeSync still reads the pairs it finds through the link; it only writes
            // nothing there.
            crate::portable::Mode::ReadOnly { link: Some(link), .. } => format!("{} is a link, so VibeSync writes nothing there: changes are kept until VibeSync closes, and pairs can't be synced from here. {PORTABLE_TRACE}", crate::format::shown(&link.to_string_lossy())),
            crate::portable::Mode::ReadOnly { link: None, .. } => format!("{data} cannot be written: settings and pairs are kept until VibeSync closes, and pairs can't be synced from here. {PORTABLE_TRACE}"),
            crate::portable::Mode::Installed => String::new(),
        }));
        app
    }

    /// What the pair checks need from where this copy keeps its files: its own folders in both
    /// places (no side may be among them), a portable copy's drive and this PC's id.
    pub(crate) fn place(&self) -> pair::Place {
        let mut own = vec![self.env.config.clone(), self.env.local.clone()];
        own.extend(self.env.also.iter().cloned());
        pair::Place { own, drive: self.env.place.dir().and_then(crate::portable::drive_of), machine: crate::portable::machine_id(), read_only: self.env.place.read_only() }
    }

    /// What a pair whose folders are chosen now records as its PC (`Pair::machine`): this PC's id
    /// when portable, nothing when installed.
    pub(crate) fn saved_on(&self) -> String {
        if self.env.place.portable() { crate::portable::machine_id().unwrap_or_default() } else { String::new() }
    }

    pub(crate) fn ui(&self) -> Option<AppWindow> {
        self.ui.upgrade()
    }

    pub(crate) fn next_seq(&self) -> u64 {
        self.seq.set(self.seq.get() + 1);
        self.seq.get()
    }

    pub(crate) fn now(&self) -> i64 {
        (self.env.clock)()
    }

    pub(crate) fn sender(&self) -> impl Fn(Msg) + Send + 'static {
        let tx = self.tx.clone();
        let wake = self.env.wake.clone();
        move |m| {
            let _ = tx.send(m);
            wake();
        }
    }

    pub(crate) fn data_dir(&self, id: &str) -> PathBuf {
        pair::pair_dir(&self.env.local, id)
    }

    // ---------- start ----------

    /// Load the pairs and their last results, select the last pair (comparing it if it says
    /// so).
    pub fn boot(&self) {
        if self.prefs.broken() {
            self.toast("prefs.json could not be read: the settings are back to their defaults, and the old file will be kept as prefs.json.broken.", ToastKind::Error);
        }
        if self.env.place.read_only() {
            self.toast(READ_ONLY, ToastKind::Info);
        }
        match self.store.load(10) {
            Ok((v, warn)) => {
                if let Some(w) = warn {
                    self.toast(w, ToastKind::Error);
                }
                *self.pairs.borrow_mut() = v;
            }
            Err(e) => self.toast(format!("VibeSync could not read its list of pairs ({}). It is not saved over until it can be read.", crate::copy::describe(&e)), ToastKind::Error),
        }
        let ids: Vec<String> = self.pairs.borrow().iter().map(|p| p.id.clone()).collect();
        for id in ids {
            self.load_last(&id);
        }
        // The prefs as `new` read them: not read again on this thread.
        let last = self.own_prefs.borrow().last_pair.clone();
        let first = self.pairs.borrow().iter().find(|p| Some(&p.id) == last.as_ref()).or(self.pairs.borrow().first()).map(|p| p.id.clone());
        if let Some(id) = first {
            self.select(&id);
        }
        self.refresh();
    }

    fn wire(&self, ui: &AppWindow) {
        ui.set_rows(ModelRc::from(self.model.clone() as Rc<dyn Model<Data = crate::SyncRow>>));
        // Closing during a sync stops it between files first (what is done stays done and its
        // state is written), then the window goes.
        let me = self.me.clone();
        ui.window().on_close_requested(move || match me.upgrade() {
            Some(a) if a.syncing() => {
                a.closing.set(true);
                a.cancel();
                a.say("Stopping the sync between files, then closing…");
                slint::CloseRequestResponse::KeepWindowShown
            }
            Some(a) => {
                a.stop_compare();
                slint::CloseRequestResponse::HideWindow
            }
            None => slint::CloseRequestResponse::HideWindow,
        });
        let w = self.me.clone();
        macro_rules! on {
            ($setter:ident, |$a:ident $(, $arg:ident : $t:ty)*| $body:expr) => {{
                let w = w.clone();
                ui.$setter(move |$($arg: $t),*| {
                    if let Some($a) = w.upgrade() {
                        $body
                    }
                });
            }};
        }
        macro_rules! on_ret {
            ($setter:ident, $default:expr, |$a:ident $(, $arg:ident : $t:ty)*| $body:expr) => {{
                let w = w.clone();
                ui.$setter(move |$($arg: $t),*| match w.upgrade() {
                    Some($a) => $body,
                    None => $default,
                });
            }};
        }
        on!(on_toggle_theme, |a| a.toggle_theme());
        on!(on_toast_action, |a, id: i32| a.dismiss_toast(id));
        on!(on_toast_dismissed, |a, id: i32| a.dismiss_toast(id));
        on!(on_dialogs_closed, |a| a.dialogs_closed());
        on!(on_check_install, |a| a.check_install());
        on!(on_open_site, |a| (a.env.open_url)(crate::check::SITE));
        on_ret!(on_copy_text, false, |a, t: SharedString| a.copy_text(&t));
        on!(on_pair_picked, |a, i: i32| a.pick_pair(i));
        on_ret!(on_pair_key, -1, |a, d: i32| a.pair_key(d));
        on!(on_new_pair, |a| a.new_pair(None, None));
        on!(on_browse_empty, |a, i: i32| a.browse_empty(if i == 0 { Side::Left } else { Side::Right }));
        on!(on_pair_settings, |a| a.pair_settings());
        on!(on_mode_picked, |a, i: i32| a.set_mode(mode_of(i)));
        on!(on_compare_picked, |a, i: i32| a.set_compare(if i == 1 { Compare::Content } else { Compare::Time }));
        on!(on_compare, |a| a.compare());
        on!(on_sync, |a| a.sync());
        on!(on_cancel, |a| a.cancel());
        on!(on_banner_action, |a, i: i32| a.banner_action(i));
        on!(on_total_picked, |a, i: i32| a.total_picked(i));
        on!(on_row_pressed, |a, i: i32, ctrl: bool, shift: bool| a.row_pressed(i as usize, ctrl, shift));
        on!(on_menu_asked, |a, i: i32| a.menu_asked(i as usize));
        on!(on_menu_picked, |a, k: i32| a.menu_picked(k as usize));
        on_ret!(on_list_key, false, |a, t: SharedString, ctrl: bool, shift: bool, page: i32| a.list_key(&t, ctrl, shift, page.max(1) as usize));
        on_ret!(on_window_key, false, |a, t: SharedString, ctrl: bool, shift: bool| a.window_key(&t, ctrl, shift));
        on!(on_pair_dialog_save, |a| a.form_save());
        on!(on_pair_dialog_cancel, |a| a.close_form());
        on!(on_pair_dialog_remove, |a| a.ask_remove());
        on!(on_confirm_accepted, |a| a.confirm_answer(true));
        on!(on_confirm_cancelled, |a| a.confirm_answer(false));
        let f = ui.global::<crate::Form>();
        let w2 = w.clone();
        f.on_changed(move || {
            if let Some(a) = w2.upgrade() {
                a.form_changed()
            }
        });
        let w2 = w.clone();
        f.on_browse(move |i| {
            if let Some(a) = w2.upgrade() {
                a.form_browse(if i == 0 { Side::Left } else { Side::Right })
            }
        });
        let w2 = w.clone();
        f.on_chip_add(move |t| {
            if let Some(a) = w2.upgrade() {
                a.chip_add(t.to_string())
            }
        });
        let w2 = w.clone();
        f.on_chip_remove(move |i| {
            if let Some(a) = w2.upgrade() {
                a.chip_remove(i)
            }
        });
        let w2 = w.clone();
        f.on_developer(move || {
            if let Some(a) = w2.upgrade() {
                a.chip_developer()
            }
        });
        let w2 = w.clone();
        f.on_field_escaped(move |i| w2.upgrade().is_some_and(|a| a.field_escaped(i)));
    }

    // ---------- messages ----------

    /// Handle every message waiting (the app calls this when woken).
    pub fn pump(&self) {
        while let Ok(m) = self.rx.try_recv() {
            self.handle(m);
        }
        // prefs.json went bad while the window was open: the save that just kept it aside is said.
        if self.prefs.take_went_bad() {
            self.toast("prefs.json could not be read when the settings were saved; it was kept as prefs.json.broken, and this window's settings were saved in its place.", ToastKind::Error);
        }
    }

    fn handle(&self, m: Msg) {
        match m {
            Msg::Compared { seq, result } => self.compared(seq, *result),
            Msg::Synced { seq, report } => self.synced(seq, report),
            Msg::Probed { seq, probe } => {
                self.awaited.borrow_mut().remove(&seq);
                self.probed(seq, probe);
            }
            Msg::Picked { what, path } => self.picked(what, path),
            Msg::PairsSaved(r) => self.pairs_saved(r),
            Msg::Revealed { seq, found } => {
                self.awaited.borrow_mut().remove(&seq);
                if seq == self.reveal_wait.get() {
                    if found.is_empty() {
                        self.toast("The old versions folder is not there any more.", ToastKind::Error);
                    }
                    for f in found {
                        if let Err(e) = self.env.shell.reveal(&f) {
                            self.toast(e, ToastKind::Error);
                        }
                    }
                }
            }
        }
    }

    pub fn busy(&self) -> bool {
        !matches!(*self.work.borrow(), Work::Idle)
    }

    pub fn syncing(&self) -> bool {
        matches!(*self.work.borrow(), Work::Syncing { .. })
    }

    // ---------- the pairs ----------

    pub(crate) fn pair(&self, id: &str) -> Option<Pair> {
        self.pairs.borrow().iter().find(|p| p.id == id).cloned()
    }

    pub(crate) fn current(&self) -> Option<Pair> {
        let id = self.selected.borrow().clone()?;
        self.pair(&id)
    }

    /// Change the list of pairs and save it. The window shows the change at once, from its own
    /// list; the save runs on a thread of its own (pairs.json beside the prefs may be on a share
    /// that stops answering, and a read there froze the window). The change lands on the list as
    /// it is on disk right before that save: another VibeSync may have added or changed pairs
    /// since this one read it, and those stay. Changes are saved in the order made; a list that
    /// cannot be read right now is never saved over, and a change that could not be saved waits
    /// for the next save (`pairs_saved` says so).
    pub(crate) fn change_pairs(&self, c: Change) -> u64 {
        c.apply(&mut self.pairs.borrow_mut());
        if let Change::Remove { id, .. } = &c {
            self.lasts.borrow_mut().remove(id);
            self.last_unread.borrow_mut().remove(id);
        }
        self.load_new_lasts();
        self.store.stage(c);
        let n = {
            let mut s = self.saves.borrow_mut();
            s.staged += 1;
            s.staged
        };
        self.save_pairs();
        n
    }

    /// A save of the staged pair changes, on a thread of its own.
    fn save_pairs(&self) {
        self.saves.borrow_mut().running += 1;
        let (store, send) = (self.store.clone(), self.sender());
        std::thread::spawn(move || store.flush(|r| send(Msg::PairsSaved(r))));
    }

    /// The status line says `text` once change `n` (`change_pairs`' number) is in the file: never
    /// "Saved" for a change that then could not be saved.
    pub(crate) fn say_when_saved(&self, n: u64, text: String) {
        if self.saves.borrow().saved >= n {
            self.say(text);
        } else {
            self.saves.borrow_mut().notes.push((n, text));
        }
    }

    /// A save of the staged pair changes came back. Saved: its notes are said, and once no save
    /// runs the list becomes the file's (`show_saved`). Not saved: said, the changes stay staged,
    /// the list marks the pairs not saved yet, and the changes are tried again every
    /// `PAIRS_RETRY` until a save lands (and at the next change and at exit).
    fn pairs_saved(&self, r: Flushed) {
        {
            let mut s = self.saves.borrow_mut();
            s.running = s.running.saturating_sub(1);
        }
        match r {
            Flushed::Nothing => {}
            Flushed::Saved { list, done, warn } => {
                if let Some(w) = warn {
                    self.toast(w, ToastKind::Error);
                }
                let (due, was_failed) = {
                    let mut s = self.saves.borrow_mut();
                    s.saved += done as u64;
                    s.latest = Some(list);
                    let saved = s.saved;
                    let (due, rest): (Vec<_>, Vec<_>) = std::mem::take(&mut s.notes).into_iter().partition(|(n, _)| *n <= saved);
                    s.notes = rest;
                    (due, std::mem::take(&mut s.failed))
                };
                if was_failed {
                    let stale: Vec<i32> = self.toasts.borrow().iter().filter(|t| t.1.starts_with(PAIRS_NOT_SAVED)).map(|t| t.0).collect();
                    for id in stale {
                        self.dismiss_toast(id);
                    }
                    self.toast("The list of pairs is saved now.", ToastKind::Info);
                    self.refresh();
                }
                for (_, text) in due {
                    self.say(text);
                }
            }
            Flushed::Failed { reading, why, warn } => {
                if let Some(w) = warn {
                    self.toast(w, ToastKind::Error);
                }
                self.saves.borrow_mut().failed = true;
                let what = if reading { format!("{PAIRS_NOT_SAVED} read ({why}), so it was not saved over.") } else { format!("{PAIRS_NOT_SAVED} saved ({why}).") };
                self.toast(format!("{what} Your change stays in this window, and VibeSync keeps trying to save it; if it still cannot, the pair is back as it was the next time VibeSync starts."), ToastKind::Error);
                self.refresh();
            }
        }
        let running = self.saves.borrow().running;
        // The newest saved list only once no save runs: the staged changes are then the ones no
        // save has taken (only this thread stages), so none shows undone for a moment.
        if running == 0 {
            let latest = self.saves.borrow_mut().latest.take();
            if let Some(list) = latest {
                self.show_saved(list);
            }
        }
        let pending = !self.store.pending().is_empty();
        if pending && running == 0 && !self.retry.running() {
            let me = self.me.clone();
            self.retry.start(TimerMode::Repeated, PAIRS_RETRY, move || {
                if let Some(a) = me.upgrade() {
                    a.retry_pairs();
                }
            });
        } else if !pending {
            self.retry.stop();
        }
    }

    /// The retry timer: the staged changes saved again, unless a save runs; none left, it stops.
    fn retry_pairs(&self) {
        if self.store.pending().is_empty() {
            self.retry.stop();
        } else if self.saves.borrow().running == 0 {
            self.save_pairs();
        }
    }

    /// The list as a save wrote it (pairs another VibeSync or the command line added meanwhile
    /// join it), with the changes staged since on top. When that changes the pair on screen
    /// (the command line edited it), its preview goes, as a pick of another pair does, so Sync
    /// never runs a plan made for other folders; a sync under way keeps its own copy and its
    /// result asks for a new compare anyway.
    fn show_saved(&self, list: Vec<Pair>) {
        let mut shown = list;
        for c in self.store.pending() {
            c.apply(&mut shown);
        }
        if shown == *self.pairs.borrow() {
            return;
        }
        let before = self.current();
        // A pair gone, or whose folders changed (the command line or another window pointed it
        // elsewhere), keeps no last result or read error from before: the changed ones are read
        // again for their new folders (`load_last`), as a restart would.
        let moved = |old: &Pair, new: &Pair| fold(&old.left.to_string_lossy()) != fold(&new.left.to_string_lossy()) || fold(&old.right.to_string_lossy()) != fold(&new.right.to_string_lossy()) || old.forgotten != new.forgotten;
        let stale: Vec<String> = self.pairs.borrow().iter().filter(|old| shown.iter().find(|p| p.id == old.id).is_none_or(|p| moved(old, p))).map(|p| p.id.clone()).collect();
        for id in &stale {
            self.lasts.borrow_mut().remove(id);
            self.last_unread.borrow_mut().remove(id);
        }
        *self.pairs.borrow_mut() = shown;
        self.load_new_lasts();
        if self.current() != before && !self.syncing() {
            self.stop_compare();
            *self.error.borrow_mut() = None;
            self.view.borrow_mut().clear();
            self.model.reset();
        }
        self.refresh();
    }

    /// The last result of each pair in the list that has none in memory yet.
    fn load_new_lasts(&self) {
        let ids: Vec<String> = self.pairs.borrow().iter().filter(|p| !self.lasts.borrow().contains_key(&p.id)).map(|p| p.id.clone()).collect();
        for id in ids {
            self.load_last(&id);
        }
    }

    /// pairs.json's store, for the exit's bounded save (`Pairs::finish`).
    pub fn pairs_store(&self) -> Arc<Pairs> {
        self.store.clone()
    }

    /// A prefs change (an absolute setter): this window's copy takes it at once; the store puts
    /// it onto prefs.json as read right before the write, off the UI thread (another instance's
    /// prefs stay, nothing is written while the file cannot be read).
    pub(crate) fn remember(&self, f: impl Fn(&mut Prefs) + Send + Sync + 'static) {
        f(&mut self.own_prefs.borrow_mut());
        self.prefs.change(f);
    }

    /// A pair's last.json into the list's memory: none, a result, or unknown. A result from before
    /// the pair's folders changed is none (`Last::is_of`): its file waits for the change's save.
    pub(crate) fn load_last(&self, id: &str) {
        match pair::read_last_with(&self.data_dir(id), !self.env.place.read_only()) {
            Ok(l) => {
                self.last_unread.borrow_mut().remove(id);
                let drive = self.env.place.dir().and_then(crate::portable::drive_of);
                if let Some(l) = l.filter(|l| self.pair(id).is_none_or(|p| l.is_of(&p, drive, || pair::state_is_of(&p, &self.data_dir(id), drive)))) {
                    self.lasts.borrow_mut().insert(id.to_string(), l);
                }
            }
            Err(e) => {
                self.last_unread.borrow_mut().insert(id.to_string(), crate::copy::describe(&e));
            }
        }
    }

    fn pick_pair(&self, i: i32) {
        if self.syncing() {
            return;
        }
        let id = self.pairs.borrow().get(i.max(0) as usize).map(|p| p.id.clone());
        // A last result that could not be read is read again at a pick (the shown pair too).
        if let Some(id) = &id
            && self.last_unread.borrow().contains_key(id)
        {
            self.load_last(id);
            self.refresh();
        }
        if let Some(id) = id
            && self.selected.borrow().as_deref() != Some(id.as_str())
        {
            self.select(&id);
            self.refresh();
        }
    }

    /// Up (-1) or Down (+1) in the pair list: the pair above or below the shown one,
    /// as a click on it would pick it; none shown, the first. Returns the row shown after it
    /// (a sync running keeps the old one), or -1 for none, for the list to keep it
    /// in view.
    fn pair_key(&self, d: i32) -> i32 {
        let at = || {
            let (pairs, sel) = (self.pairs.borrow(), self.selected.borrow());
            sel.as_deref().and_then(|s| pairs.iter().position(|p| p.id == s))
        };
        let n = self.pairs.borrow().len() as i32;
        if n == 0 {
            return -1;
        }
        self.pick_pair(at().map_or(0, |i| (i as i32 + d).clamp(0, n - 1)));
        at().map_or(-1, |i| i as i32)
    }

    /// Show a pair: its header, an empty preview (or its compare, if it says so).
    pub(crate) fn select(&self, id: &str) {
        self.stop_compare();
        *self.selected.borrow_mut() = Some(id.to_string());
        *self.error.borrow_mut() = None;
        self.view.borrow_mut().clear();
        self.model.reset();
        if self.own_prefs.borrow().last_pair.as_deref() != Some(id) {
            let id = id.to_string();
            self.remember(move |p| p.last_pair = Some(id.clone()));
        }
        if self.pair(id).is_some_and(|p| p.compare_on_open) {
            self.compare();
        }
    }

    fn set_mode(&self, m: Mode) {
        self.edit_current(|p| p.mode = m);
    }

    fn set_compare(&self, c: Compare) {
        self.edit_current(|p| p.compare = c);
    }

    /// A change from the header: saved at once; a preview on screen is made again for it.
    fn edit_current(&self, f: impl FnOnce(&mut Pair)) {
        if self.busy() {
            return;
        }
        let Some(id) = self.selected.borrow().clone() else { return };
        let Some(mut p) = self.pair(&id) else { return };
        let before = p.clone();
        f(&mut p);
        if p == before {
            return;
        }
        self.change_pairs(Change::Put(p));
        let shown = self.view.borrow().shown.is_some() || self.error.borrow().is_some();
        self.view.borrow_mut().clear();
        self.model.reset();
        if shown {
            self.compare();
        } else {
            self.refresh();
        }
    }

    // ---------- compare ----------

    pub fn compare(&self) {
        if self.busy() {
            return;
        }
        let Some(p) = self.current() else { return };
        let seq = self.next_seq();
        let ctl = Arc::new(Control::default());
        *self.work.borrow_mut() = Work::Comparing { seq, ctl: ctl.clone() };
        *self.error.borrow_mut() = None;
        self.view.borrow_mut().clear();
        self.model.reset();
        let data = self.data_dir(&p.id);
        let send = self.sender();
        let place = self.place();
        std::thread::spawn(move || {
            let result = run::compare(&p, &data, &place, &ctl);
            send(Msg::Compared { seq, result: Box::new(result) });
        });
        self.refresh();
    }

    /// A compare under way stops (its answer will not count).
    pub(crate) fn stop_compare(&self) {
        let w = std::mem::replace(&mut *self.work.borrow_mut(), Work::Idle);
        match w {
            Work::Comparing { ctl, .. } => ctl.cancel(),
            other => *self.work.borrow_mut() = other,
        }
    }

    fn compared(&self, seq: u64, result: Result<Compared, String>) {
        let ours = matches!(*self.work.borrow(), Work::Comparing { seq: s, .. } if s == seq);
        if !ours {
            return; // another pair, or cancelled
        }
        *self.work.borrow_mut() = Work::Idle;
        let id = self.selected.borrow().clone().unwrap_or_default();
        match result {
            Ok(c) => {
                self.view.borrow_mut().show(id, c);
                self.model.reset();
            }
            Err(e) => *self.error.borrow_mut() = Some(e),
        }
        self.refresh();
    }

    // ---------- sync ----------

    pub(crate) fn can_sync(&self) -> bool {
        let v = self.view.borrow();
        // A read-only portable copy compares but never syncs (no lock or record could be kept).
        !self.busy() && !self.env.place.read_only() && v.shown.as_ref().is_some_and(|s| s.outcomes.is_none() && !s.stale && s.plan.has_work())
    }

    pub fn sync(&self) {
        if !self.can_sync() {
            return;
        }
        let ask = table::ask(self.view.borrow().shown.as_ref().unwrap());
        if let Some((t, hold)) = ask {
            let tail = if hold { "Old versions keep everything for a while, but check the preview first" } else { "Check the preview first" };
            let body = format!("{t} {tail}: is the right drive connected, is it the folder you meant?");
            self.ask(Confirm::SyncAnyway, "Sync anyway?", body, "Sync anyway", true);
            return;
        }
        let Some(p) = self.current() else { return };
        let (plan, generation, n, anyway) = {
            let v = self.view.borrow();
            let s = v.shown.as_ref().unwrap();
            // "Sync anyway" was said to this very plan (any change to it takes the yes back).
            (s.plan.clone(), s.generation, s.plan.rows.len(), if s.hold_ok { s.plan.check() } else { None })
        };
        let out = Arc::new(Outcomes::new(n));
        self.view.borrow_mut().shown.as_mut().unwrap().outcomes = Some(out.clone());
        let seq = self.next_seq();
        let mut ctl = Control::default();
        if let Some(h) = self.env.step_hook.clone() {
            ctl.before_step = Some(Box::new(move |rel: &str| h(rel)));
        }
        let ctl = Arc::new(ctl);
        *self.work.borrow_mut() = Work::Syncing { seq, ctl: ctl.clone(), pair: Box::new(p.clone()) };
        let data = self.data_dir(&p.id);
        let (zone, now, send) = (self.env.zone.clone(), self.now(), self.sender());
        let drive = self.place().drive;
        // pairs.json is looked at again under the pair's lock (another window or the command line
        // may have changed the pair since this window read it), unless this window keeps its list
        // in memory only or has its own change of this pair not saved yet: then its pair is the
        // one meant.
        let own_change = self.store.pending().iter().any(|c| matches!(c, Change::Put(x) if x.id == p.id));
        let pairs = (!self.store.is_memory_only() && !own_change).then(|| self.store.path().to_path_buf());
        std::thread::spawn(move || {
            let req = run::Request { pair: &p, plan: &plan, data: &data, generation, zone: &*zone, now, anyway, drive, pairs: pairs.as_deref() };
            let report = run::sync(&req, &ctl, &out);
            drop(plan);
            send(Msg::Synced { seq, report });
        });
        self.model.reset();
        self.refresh();
    }

    pub fn cancel(&self) {
        match &*self.work.borrow() {
            Work::Comparing { ctl, .. } | Work::Syncing { ctl, .. } => ctl.cancel(),
            Work::Idle => {}
        }
    }

    fn synced(&self, seq: u64, report: Report) {
        let ran = match &*self.work.borrow() {
            Work::Syncing { seq: s, pair, .. } if *s == seq => Some(pair.clone()),
            _ => None,
        };
        let Some(ran) = ran else { return };
        *self.work.borrow_mut() = Work::Idle;
        let id = self.selected.borrow().clone().unwrap_or_default();
        // A sync refused before it began changed nothing and wrote no record: the list keeps the
        // pair's last sync (the toast and the line above the preview say why this one did not run).
        // The result is of the folders this sync ran on: when the list read meanwhile points the
        // pair elsewhere (another window changed it), it is not the pair's, as after a restart.
        // This window's own sync of them just ended, so no time or state on disk needs asking.
        if report.started {
            let drive = self.env.place.dir().and_then(crate::portable::drive_of);
            let last = Last::of(&ran, drive, self.now(), report.outcome, report.message.clone());
            if self.pair(&id).is_some_and(|p| last.is_of(&p, drive, || true)) {
                self.lasts.borrow_mut().insert(id.clone(), last);
                self.last_unread.borrow_mut().remove(&id);
            }
        }
        // A one-way pair from another PC, synced here on the person's own press: it is this PC's
        // from now on.
        let here = crate::portable::machine_id();
        if report.started
            && let Some(mut p) = self.pair(&id)
            && p.from_another_pc(here.as_deref())
        {
            p.machine = here.unwrap_or_default();
            self.change_pairs(Change::Put(p));
        }
        let refused = !report.started;
        {
            let mut v = self.view.borrow_mut();
            if let Some(s) = v.shown.as_mut() {
                if refused {
                    // Nothing was done: the plan is still good to look at, but not to run again
                    // without a compare (the reason says why).
                    s.outcomes = None;
                }
                s.report = Some(report.clone());
            }
            v.refilter();
        }
        self.model.reset();
        if refused {
            self.toast(report.message.clone(), ToastKind::Error);
            // A refused sync leaves the plan as it was; Sync stays off until the next compare.
            if let Some(s) = self.view.borrow_mut().shown.as_mut() {
                s.stale = true;
            }
        }
        // Changed elsewhere: the list as the file has it now (the window otherwise reads it again
        // only after a save of its own), so a compare again is of the pair as saved, and its last
        // result is read again for it (the old folders' result in memory is not its).
        if report.refused == Some(run::Refused::PairChanged)
            && self.saves.borrow().running == 0
            && let Some(list) = self.store.on_disk()
        {
            self.lasts.borrow_mut().remove(&id);
            self.show_saved(list);
            self.load_new_lasts();
        }
        self.refresh();
        if self.closing.get()
            && let Some(ui) = self.ui()
        {
            let _ = ui.hide();
        }
    }

    fn banner_action(&self, i: i32) {
        let actions = self.banner_actions();
        match actions.get(i.max(0) as usize).and_then(|a| a.1) {
            Some(BannerAct::Versions) => self.show_versions(),
            Some(BannerAct::Failures) => self.show_failures(),
            Some(BannerAct::Compare) => self.compare(),
            None => {}
        }
    }

    fn show_versions(&self) {
        let dirs: Vec<PathBuf> = self.view.borrow().shown.as_ref().and_then(|s| s.report.as_ref()).map(|r| r.versions.clone()).unwrap_or_default();
        let seq = self.next_seq();
        let old = self.reveal_wait.replace(seq);
        let mut aw = self.awaited.borrow_mut();
        aw.remove(&old);
        aw.insert(seq);
        drop(aw);
        let send = self.sender();
        std::thread::spawn(move || {
            let found = dirs.into_iter().filter(|d| crate::scan::is_dir(d)).collect();
            send(Msg::Revealed { seq, found });
        });
    }

    // ---------- the screen ----------

    /// Everything on screen, from the state above.
    pub fn refresh(&self) {
        let Some(ui) = self.ui() else { return };
        let sel = self.selected.borrow().clone();
        let now = self.now();
        let busy_id = if self.busy() { sel.clone() } else { None };
        // After a failed save, the pairs whose change is not in the file yet say so.
        let unsaved: Vec<String> = if self.saves.borrow().failed {
            self.store.pending().into_iter().filter_map(|c| if let Change::Put(p) = c { Some(p.id) } else { None }).collect()
        } else {
            Vec::new()
        };
        let rows: Vec<PairRow> = self
            .pairs
            .borrow()
            .iter()
            .map(|p| {
                let last = self.lasts.borrow().get(&p.id).cloned();
                let (state, line) = if busy_id.as_deref() == Some(p.id.as_str()) {
                    (2, if self.syncing() { "Syncing…".to_string() } else { "Comparing…".to_string() })
                } else if let Some(why) = self.last_unread.borrow().get(&p.id) {
                    (3, format!("Last sync unknown: its record could not be read ({why})"))
                } else {
                    match last {
                        None => (0, "Never synced".to_string()),
                        Some(l) => {
                            let ago = format::ago(&*self.env.zone, l.when, now);
                            match l.outcome {
                                Outcome::Ok => (1, format!("Synced {ago}")),
                                Outcome::Warnings => (3, format!("Synced {ago}, with problems")),
                                Outcome::Cancelled => (3, format!("Cancelled {ago}")),
                                Outcome::Failed => (4, format!("Failed {ago}")),
                            }
                        }
                    }
                };
                let line = if unsaved.contains(&p.id) { format!("Not saved yet · {line}") } else { line };
                PairRow { name: crate::format::shown(&p.name).into(), line: crate::format::shown(&line).into(), state, mode: mode_index(p.mode), selected: sel.as_deref() == Some(p.id.as_str()) }
            })
            .collect();
        sync_model(&ui.get_pairs(), rows, |m| ui.set_pairs(m));
        let cur = self.current();
        ui.set_has_pair(cur.is_some());
        let picks = self.picks.borrow().clone();
        ui.set_pick_left(crate::format::shown(&picks.0.map(|p| p.display().to_string()).unwrap_or_default()).into());
        ui.set_pick_right(crate::format::shown(&picks.1.map(|p| p.display().to_string()).unwrap_or_default()).into());
        if let Some(p) = &cur {
            ui.set_pair_name(crate::format::shown(&p.name).into());
            ui.set_left_path(crate::format::shown(&p.left.display().to_string()).into());
            ui.set_right_path(crate::format::shown(&p.right.display().to_string()).into());
            ui.set_mode(mode_index(p.mode));
            ui.set_compare_method(if p.compare == Compare::Content { 1 } else { 0 });
        }
        ui.set_busy(self.busy());
        ui.set_syncing(self.syncing());
        ui.set_can_compare(cur.is_some() && !self.busy());
        ui.set_can_sync(self.can_sync());
        ui.set_sync_tip(crate::format::shown(&self.sync_tip()).into());
        self.refresh_live(&ui);
        self.refresh_table(&ui);
        let banners: Vec<Banner> = self.banner_actions().into_iter().map(|(b, _)| b).collect();
        ui.set_banners(ModelRc::new(VecModel::from(banners)));
        // The beat: only while something runs.
        if self.busy() && !self.beat.running() {
            let me = self.me.clone();
            self.beat.start(TimerMode::Repeated, Duration::from_millis(250), move || {
                if let Some(a) = me.upgrade() {
                    a.pump();
                    if let Some(ui) = a.ui() {
                        a.refresh_live(&ui);
                        a.model.reset();
                    }
                }
            });
        } else if !self.busy() && self.beat.running() {
            self.beat.stop();
        }
    }

    fn sync_tip(&self) -> String {
        let v = self.view.borrow();
        match v.shown.as_ref() {
            Some(s) if s.stale => "Compare again first".into(),
            Some(s) if s.outcomes.is_some() => "Synced: compare again to see what is left".into(),
            Some(s) => {
                if s.plan.has_work() { "Sync these changes (Ctrl+Enter)".into() } else { "Nothing to sync".into() }
            }
            None => "Compare first".into(),
        }
    }

    /// The progress bar and line, and the status line.
    pub(crate) fn refresh_live(&self, ui: &AppWindow) {
        let live: Option<(bool, Live)> = match &*self.work.borrow() {
            Work::Comparing { ctl, .. } => Some((false, ctl.snapshot())),
            Work::Syncing { ctl, .. } => Some((true, ctl.snapshot())),
            Work::Idle => None,
        };
        match live {
            Some((syncing, l)) => {
                let secs = l.started.map(|t| t.elapsed().as_secs_f64()).unwrap_or(0.0);
                let (text, progress) = live_line(syncing, &l, secs);
                ui.set_progress(progress);
                ui.set_progress_text(crate::format::shown(&text).into());
            }
            None => {
                ui.set_progress(-2.0);
                ui.set_progress_text(SharedString::new());
            }
        }
        let note = self.note.borrow().clone();
        let note = if self.env.place.portable() && !note.is_empty() { format!("Portable · {note}") } else { note };
        ui.set_status_left(crate::format::shown(&note).into());
        ui.set_status_warn(false);
        let right = {
            let v = self.view.borrow();
            match v.shown.as_ref() {
                Some(s) => format!(
                    "left {}, {} · right {}, {}",
                    files(s.plan.left_files),
                    bytes(s.plan.left_bytes),
                    files(s.plan.right_files),
                    bytes(s.plan.right_bytes)
                ),
                None => String::new(),
            }
        };
        ui.set_status_right(crate::format::shown(&right).into());
    }

    // ---------- confirm ----------

    pub(crate) fn ask(&self, c: Confirm, title: &str, body: String, ok: &str, danger: bool) {
        let Some(ui) = self.ui() else { return };
        ui.set_confirm_title(crate::format::shown(title).into());
        ui.set_confirm_body(crate::format::shown(&body).into());
        ui.set_confirm_ok(ok.into());
        ui.set_confirm_danger(danger);
        ui.set_confirm_open(true);
        *self.confirm.borrow_mut() = Some(c);
    }

    fn confirm_answer(&self, yes: bool) {
        let c = self.confirm.borrow_mut().take();
        if let Some(ui) = self.ui() {
            ui.set_confirm_open(false);
        }
        match (c, yes) {
            (Some(Confirm::SyncAnyway), true) => {
                if let Some(s) = self.view.borrow_mut().shown.as_mut() {
                    s.hold_ok = true;
                }
                self.sync();
            }
            (Some(Confirm::RemovePair(id)), true) => self.remove_pair(&id),
            _ => {}
        }
    }

    // ---------- keys ----------

    fn window_key(&self, t: &str, ctrl: bool, _shift: bool) -> bool {
        use slint::platform::Key;
        let is = |k: Key| {
            let c: char = k.into();
            t.chars().eq(std::iter::once(c))
        };
        if is(Key::F5) {
            self.compare();
            return true;
        }
        if ctrl && is(Key::Return) {
            self.sync();
            return true;
        }
        if is(Key::Escape) && self.busy() {
            self.cancel();
            return true;
        }
        false
    }

    // ---------- About's install check ----------

    /// "Check this install": one at a time, on a worker (it reads the files and may go online);
    /// the window looks for the answer every CHECK_POLL_MS meanwhile and goes on. Closing About
    /// leaves it running: the answer lands in the rows, which About shows when it opens again.
    fn check_install(&self) {
        let Some(ui) = self.ui() else { return };
        let seq = {
            let mut st = self.check.borrow_mut();
            if st.check_rx.is_some() {
                return;
            }
            st.check_seq += 1;
            st.check_seq
        };
        let (tx, rx) = channel();
        self.check.borrow_mut().check_rx = Some(rx);
        ui.set_checking(true);
        let (inspect, fetch, release) = (self.env.inspect.clone(), self.env.fetch.clone(), self.env.release.clone());
        // An installed copy has its uninstaller and command line checked too; a portable one, its
        // exe alone.
        let installed = !self.env.place.portable();
        std::thread::spawn(move || {
            let local = inspect(&installed);
            // The exe updated or replaced under this one while it ran: nothing to compare.
            let rows = if local.replaced {
                crate::check::replaced_rows(&release, &local)
            } else {
                let fetched = fetch_within(fetch, crate::check::list_path(release.app), release.wait);
                crate::check::rows(&release, &local, fetched)
            };
            let _ = tx.send((seq, rows));
        });
        let w = self.me.clone();
        self.check_timer.start(TimerMode::Repeated, Duration::from_millis(CHECK_POLL_MS), move || {
            if let Some(a) = w.upgrade() {
                a.poll_check();
            }
        });
    }

    /// The check's answer, once it is there: the rows, and the button back.
    fn poll_check(&self) {
        let got = {
            let st = self.check.borrow();
            let Some(rx) = st.check_rx.as_ref() else { return };
            match rx.try_recv() {
                Ok((seq, rows)) => Some((seq == st.check_seq).then_some(rows)),
                Err(TryRecvError::Empty) => None,
                Err(TryRecvError::Disconnected) => Some(Some(Rows::stopped())),
            }
        };
        let Some(rows) = got else { return };
        self.check_timer.stop();
        self.check.borrow_mut().check_rx = None;
        if let Some(rows) = rows {
            self.show_rows(&rows);
        }
        if let Some(ui) = self.ui() {
            ui.set_checking(false);
            ui.set_checked(true);
        }
    }

    fn show_rows(&self, rows: &Rows) {
        let dot = |d: Dot| match d {
            Dot::Idle => CheckDot::Idle,
            Dot::Ok => CheckDot::Ok,
            Dot::Warn => CheckDot::Warn,
            Dot::Danger => CheckDot::Danger,
        };
        let all: Vec<CheckRow> = rows.all().iter().map(|(name, r)| CheckRow { name: SharedString::from(*name), text: SharedString::from(r.text.as_str()), dot: dot(r.dot) }).collect();
        self.check_rows.set_vec(all);
    }

    // ---------- toasts, prefs, clipboard ----------

    fn push_toasts(&self) {
        let ids: Vec<i32> = self.toasts.borrow().iter().map(|t| t.0).collect();
        self.toast_time.borrow_mut().retain(|id, _| ids.contains(id));
        let Some(ui) = self.ui() else { return };
        let items: Vec<ToastItem> = self.toasts.borrow().iter().map(|(id, text, kind)| ToastItem { id: *id, text: crate::format::shown(text).into(), kind: *kind, action: SharedString::new() }).collect();
        sync_toasts(&ui.get_toasts(), items, |m| ui.set_toasts(m));
    }

    pub fn toast(&self, text: impl Into<String>, kind: ToastKind) {
        let text = text.into();
        let id = self.toast_seq.get() + 1;
        self.toast_seq.set(id);
        {
            let mut t = self.toasts.borrow_mut();
            t.retain(|(_, x, _)| *x != text);
            t.push((id, text, kind));
            let n = t.len();
            if n > 3 {
                t.drain(..n - 3);
            }
        }
        self.push_toasts();
        // Good news goes by itself; a problem stays until it is dismissed.
        if kind != ToastKind::Error {
            self.arm_toast(id, 6000);
        }
    }

    /// Good news goes after `ms`, but not while a dialog is open: behind the dialog's scrim it
    /// can be read but not acted on, and the user is reading the dialog. When the last dialog
    /// closes it gets its full time again (`dialogs_closed`; the family rule, from VibeRename).
    /// An older timer of a toast does nothing.
    fn arm_toast(&self, id: i32, ms: u64) {
        let seq = {
            let mut tt = self.toast_time.borrow_mut();
            let t = tt.entry(id).or_insert((0, ms));
            t.0 += 1;
            t.0
        };
        let me = self.me.clone();
        Timer::single_shot(Duration::from_millis(ms), move || {
            let Some(a) = me.upgrade() else { return };
            let current = a.toast_time.borrow().get(&id).is_some_and(|t| t.0 == seq);
            if current && !a.ui().is_some_and(|ui| ui.get_dialog_open()) {
                a.dismiss_toast(id);
            }
        });
    }

    /// The last dialog closed: every toast that goes by itself gets its full time again.
    fn dialogs_closed(&self) {
        let all: Vec<(i32, u64)> = self.toast_time.borrow().iter().map(|(id, t)| (*id, t.1)).collect();
        for (id, ms) in all {
            self.arm_toast(id, ms);
        }
    }

    pub(crate) fn dismiss_toast(&self, id: i32) {
        self.toasts.borrow_mut().retain(|(i, _, _)| *i != id);
        self.push_toasts();
    }

    /// A line in the status bar that goes after a while.
    pub(crate) fn say(&self, text: impl Into<String>) {
        *self.note.borrow_mut() = text.into();
        let me = self.me.clone();
        let t = Timer::default();
        t.start(TimerMode::SingleShot, Duration::from_secs(10), move || {
            if let Some(a) = me.upgrade() {
                a.note.borrow_mut().clear();
                if let Some(ui) = a.ui() {
                    a.refresh_live(&ui);
                }
            }
        });
        *self.note_timer.borrow_mut() = Some(t);
        if let Some(ui) = self.ui() {
            self.refresh_live(&ui);
        }
    }

    fn copy_text(&self, t: &str) -> bool {
        let ok = crate::host::copy_text(t).is_ok();
        if !ok {
            self.toast("Could not copy: the clipboard is busy", ToastKind::Error);
        }
        ok
    }

    fn toggle_theme(&self) {
        let Some(ui) = self.ui() else { return };
        let theme = ui.global::<Theme>();
        let dark = !theme.get_dark();
        theme.set_dark(dark);
        self.remember(move |p| p.theme = Some(if dark { "dark" } else { "light" }.into()));
    }

    // ---------- for the tests ----------

    /// Wait (really) until nothing is under way and every answer is on screen, pair saves'
    /// included. Tests only: the app itself never blocks the UI thread.
    pub fn settle(&self) {
        let t0 = std::time::Instant::now();
        let idle = || !self.busy() && self.awaited.borrow().is_empty() && self.saves.borrow().running == 0;
        loop {
            self.pump();
            if idle() {
                std::thread::sleep(Duration::from_millis(2));
                self.pump();
                if idle() {
                    return;
                }
            }
            assert!(t0.elapsed().as_secs() < 60, "still working");
            std::thread::sleep(Duration::from_millis(3));
        }
    }

    pub fn pairs_now(&self) -> Vec<Pair> {
        self.pairs.borrow().clone()
    }

    pub fn selected_pair(&self) -> Option<String> {
        self.selected.borrow().clone()
    }

    /// The plan on screen, if any (tests look at rows through it).
    pub fn plan_now(&self) -> Option<Arc<crate::plan::Plan>> {
        self.view.borrow().shown.as_ref().map(|s| s.plan.clone())
    }

    pub fn report_now(&self) -> Option<Report> {
        self.view.borrow().shown.as_ref().and_then(|s| s.report.clone())
    }

    pub fn work_control(&self) -> Option<Arc<Control>> {
        match &*self.work.borrow() {
            Work::Comparing { ctl, .. } | Work::Syncing { ctl, .. } => Some(ctl.clone()),
            Work::Idle => None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum BannerAct {
    Versions,
    Failures,
    Compare,
}

impl App {
    /// The lines above the preview: the compare's notes, the safety stop, the sync's result.
    pub(crate) fn banner_actions(&self) -> Vec<(Banner, Option<BannerAct>)> {
        let mut out: Vec<(Banner, Option<BannerAct>)> = Vec::new();
        let b = |text: String, kind: i32, action: &str| Banner { text: crate::format::shown(&text).into(), kind, action: action.into() };
        let v = self.view.borrow();
        let Some(s) = v.shown.as_ref() else { return out };
        if let Some(r) = &s.report {
            let kind = match r.outcome {
                Outcome::Ok => 3,
                Outcome::Warnings | Outcome::Cancelled => 1,
                Outcome::Failed => 2,
            };
            out.push((b(r.message.clone(), kind, "Compare again"), Some(BannerAct::Compare)));
            // Counted as "Show them" shows them: rows (a folder copied whole is one).
            let n = s.not_synced_rows();
            if n > 0 {
                let what = if n == 1 { "1 item was".to_string() } else { format!("{} items were", count(n)) };
                out.push((b(format!("{what} not synced; each row says why."), 1, "Show them"), Some(BannerAct::Failures)));
            }
            if !r.versions.is_empty() {
                let keep = self.current().map(|p| p.keep_days).unwrap_or(30);
                let how_long = if keep == 0 { "for good".to_string() } else { format!("for {keep} days") };
                out.push((b(format!("What this sync replaced or removed is kept as old versions {how_long}."), 0, "Show old versions"), Some(BannerAct::Versions)));
            }
            return out;
        }
        let ask = table::ask_text(s);
        for n in &s.notes {
            // The emptied side's note is said once, in the line that says Sync asks.
            if s.emptied.is_some() && n.contains("holds no file VibeSync would sync") {
                continue;
            }
            out.push((b(n.clone(), 1, ""), None));
        }
        if let Some(t) = ask {
            out.push((b(format!("{t} Sync asks once more before it starts."), 2, ""), None));
        }
        out
    }
}

/// The progress line and bar (0..1, or -1 while the size is not known yet). `secs`: how long
/// the copying has run. Speed and time left only once there is something to go by (3 s and
/// some bytes): an early guess would be invented, not measured.
pub(crate) fn live_line(syncing: bool, l: &Live, secs: f64) -> (String, f32) {
    match l.phase {
        Phase::Starting => (if syncing { "Starting…".into() } else { "Comparing…".into() }, -1.0),
        Phase::Comparing => (format!("Comparing: {} entries looked at so far", count(l.scanned)), -1.0),
        Phase::Reading => (format!("Comparing contents: {} read · {}", bytes(l.bytes_done), crate::format::elide_middle(&l.current, 80)), -1.0),
        Phase::Syncing | Phase::Removing => {
            let p = if l.bytes_total > 0 { l.bytes_done as f32 / l.bytes_total as f32 } else if l.files_total > 0 { l.files_done as f32 / l.files_total as f32 } else { 0.0 };
            let mut text = format!("{} of {} · {} of {}", count(l.files_done), files(l.files_total), bytes(l.bytes_done), bytes(l.bytes_total));
            if secs >= 3.0 && l.bytes_done > 0 {
                let speed = l.bytes_done as f64 / secs;
                text.push_str(&format!(" · {}/s", bytes(speed as u64)));
                let left = l.bytes_total.saturating_sub(l.bytes_done) as f64 / speed;
                if left >= 1.0 {
                    text.push_str(&format!(" · about {} left", crate::format::duration(left.round() as i64)));
                }
            }
            text.push_str(&format!(" · {}", crate::format::elide_middle(&l.current, 70)));
            (text, p.clamp(0.0, 1.0))
        }
        Phase::Tidying => ("Tidying old versions…".into(), -1.0),
    }
}

/// Replace a model's rows, touching only those that changed (a list keeps its scroll and
/// redraws only what moved).
pub(crate) fn sync_model<T: Clone + PartialEq + 'static>(m: &ModelRc<T>, rows: Vec<T>, set: impl FnOnce(ModelRc<T>)) {
    if let Some(vm) = m.as_any().downcast_ref::<VecModel<T>>()
        && vm.row_count() == rows.len()
    {
        for (i, r) in rows.into_iter().enumerate() {
            if vm.row_data(i).as_ref() != Some(&r) {
                vm.set_row_data(i, r);
            }
        }
        return;
    }
    set(ModelRc::new(VecModel::from(rows)));
}

/// The toasts, changed in place: a toast that went loses its row, one that stays keeps
/// its row and so its Slint instance (a screen reader does not read it out again, an error not
/// assertively), a new one joins at the end, where toasts always join.
pub(crate) fn sync_toasts(m: &ModelRc<ToastItem>, rows: Vec<ToastItem>, set: impl FnOnce(ModelRc<ToastItem>)) {
    let Some(vm) = m.as_any().downcast_ref::<VecModel<ToastItem>>() else {
        set(ModelRc::new(VecModel::from(rows)));
        return;
    };
    for i in (0..vm.row_count()).rev() {
        if !vm.row_data(i).is_some_and(|t| rows.iter().any(|r| r.id == t.id)) {
            vm.remove(i);
        }
    }
    for r in rows {
        match vm.iter().position(|t| t.id == r.id) {
            Some(i) if vm.row_data(i).as_ref() != Some(&r) => vm.set_row_data(i, r),
            Some(_) => {}
            None => vm.push(r),
        }
    }
}
