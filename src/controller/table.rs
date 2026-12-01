//! The preview table: what is on screen of a plan (the filter the totals strip sets), each
//! row's look, selection and keys, the action menu, the totals.

use super::{App, action_code};
use crate::format::{bytes, count, files};
use crate::plan::{Action, Hold, Kind, Plan, Shape, Side, Why};
use crate::run::{Compared, Done, Outcomes, Report};
use crate::state::NONE;
use crate::time::Zone;
use crate::{AppWindow, MenuEntry, SyncRow, Total};
use slint::{Model, ModelNotify, ModelRc, ModelTracker, SharedString, VecModel};
use std::cell::RefCell;
use std::collections::BTreeSet;
use std::rc::Rc;
use std::sync::Arc;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Filter {
    Changes,
    ToRight,
    ToLeft,
    Remove,
    Moves,
    Conflicts,
    Same,
    Skipped,
    Failed,
    All,
}

/// A compare's plan on screen, and what became of it.
pub struct Shown {
    pub pair: String,
    pub plan: Arc<Plan>,
    pub generation: u64,
    pub notes: Vec<String>,
    /// Set when a sync starts: each row's outcome as it goes.
    pub outcomes: Option<Arc<Outcomes>>,
    pub report: Option<Report>,
    /// The safety stop was answered "sync anyway" for this plan.
    pub hold_ok: bool,
    /// A side emptied together with its VibeSync folder (`run::Compared::emptied`): Sync asks
    /// first, as the safety stop does.
    pub emptied: Option<Side>,
    /// A sync of it was refused (the pair changed meanwhile): compare again first.
    pub stale: bool,
}

impl Shown {
    /// Did the sync fail this row, or leave it alone for a reason (the "not synced" filter)?
    pub fn not_synced(&self, i: usize) -> bool {
        self.plan.shown(i) && self.outcomes.as_ref().is_some_and(|o| o.get(i) == Done::Failed || (o.get(i) == Done::Left && o.why(i).is_some()))
    }

    /// How many rows "Show them" shows: what the banner and the chip count (a folder copied
    /// whole whose files failed is one row; its files' reasons are in its tooltip).
    pub fn not_synced_rows(&self) -> u64 {
        if !self.report.as_ref().is_some_and(|r| r.started) {
            return 0;
        }
        (0..self.plan.rows.len()).filter(|&i| self.not_synced(i)).count() as u64
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Choice {
    Nothing,
    Set(Action),
    Reset,
    Inside(Option<Action>),
}

pub struct TableView {
    pub shown: Option<Shown>,
    pub filter: Filter,
    /// Plan rows on screen, in order.
    pub visible: Vec<u32>,
    pub selected: BTreeSet<u32>,
    pub cursor: Option<u32>,
    pub anchor: Option<u32>,
    pub menu_row: Option<u32>,
    pub menu: Vec<Choice>,
    pub scroll_seq: i32,
    zone: Arc<dyn Zone + Send + Sync>,
}

impl TableView {
    pub fn new(zone: Arc<dyn Zone + Send + Sync>) -> TableView {
        TableView { shown: None, filter: Filter::Changes, visible: Vec::new(), selected: BTreeSet::new(), cursor: None, anchor: None, menu_row: None, menu: Vec::new(), scroll_seq: 0, zone }
    }

    pub fn clear(&mut self) {
        self.shown = None;
        self.visible.clear();
        self.selected.clear();
        self.cursor = None;
        self.anchor = None;
        self.menu_row = None;
        self.filter = Filter::Changes;
    }

    pub fn show(&mut self, pair: String, c: Compared) {
        self.clear();
        self.shown = Some(Shown { pair, plan: Arc::new(c.plan), generation: c.generation, notes: c.notes, outcomes: None, report: None, hold_ok: false, emptied: c.emptied, stale: false });
        self.refilter();
    }

    fn passes(&self, s: &Shown, i: usize) -> bool {
        let r = &s.plan.rows[i];
        if !s.plan.shown(i) {
            return false;
        }
        let e = r.effective;
        let renamed = e == Action::Same && r.case_fix.is_some();
        match self.filter {
            Filter::Changes => e != Action::Same || renamed,
            Filter::ToRight => matches!(e, Action::CopyRight | Action::KeepBoth),
            Filter::ToLeft => matches!(e, Action::CopyLeft | Action::KeepBoth),
            Filter::Remove => matches!(e, Action::RemoveLeft | Action::RemoveRight),
            Filter::Moves => matches!(e, Action::MoveRight | Action::MoveLeft) || renamed,
            Filter::Conflicts => r.conflict,
            Filter::Same => e == Action::Same && !r.dir && !renamed,
            Filter::Skipped => e == Action::Skip && !(r.conflict && r.chosen.is_none()),
            Filter::Failed => s.not_synced(i),
            Filter::All => true,
        }
    }

    /// The rows the filter lets through, with the folders they are in as their headings: a
    /// folder heads the rows only when files of its own are among them (its subfolders' rows
    /// carry their whole path, so `a`, `a\b` and `a\b\c` do not stack up above one file).
    pub fn refilter(&mut self) {
        self.visible.clear();
        let Some(s) = self.shown.as_ref() else { return };
        let n = s.plan.rows.len();
        let mut pass = vec![false; n];
        let mut heads = vec![false; n];
        for i in (0..n).rev() {
            pass[i] = self.passes(s, i);
            let r = &s.plan.rows[i];
            if pass[i] && !r.dir && r.parent != NONE {
                heads[r.parent as usize] = true;
            }
        }
        let vis: Vec<u32> = (0..n).filter(|&i| pass[i] || (s.plan.rows[i].dir && heads[i])).map(|i| i as u32).collect();
        self.visible = vis;
        let keep: BTreeSet<u32> = self.visible.iter().copied().collect();
        self.selected.retain(|i| keep.contains(i));
        if self.cursor.is_some_and(|c| !keep.contains(&c)) {
            self.cursor = None;
        }
    }

    fn index_of(&self, row: u32) -> Option<usize> {
        self.visible.iter().position(|&r| r == row)
    }
}

fn side_changed(why: Why, side: Side) -> bool {
    match side {
        Side::Left => matches!(why, Why::NewLeft | Why::ChangedLeft | Why::BothChanged | Why::BothNew | Why::ChangedLeftDeletedRight | Why::TypeChangedLeft | Why::MovedLeft),
        Side::Right => matches!(why, Why::NewRight | Why::ChangedRight | Why::BothChanged | Why::BothNew | Why::DeletedLeftChangedRight | Why::TypeChangedRight | Why::MovedRight),
    }
}

fn present(a: Action) -> &'static str {
    match a {
        Action::Same => "same",
        Action::CopyRight => "copy right",
        Action::CopyLeft => "copy left",
        Action::RemoveLeft => "remove left",
        Action::RemoveRight => "remove right",
        Action::MoveRight => "move right",
        Action::MoveLeft => "move left",
        Action::KeepBoth => "keep both",
        Action::Skip => "skip",
    }
}

fn past(a: Action) -> &'static str {
    match a {
        Action::Same => "same",
        Action::CopyRight => "copied right",
        Action::CopyLeft => "copied left",
        Action::RemoveLeft => "removed left",
        Action::RemoveRight => "removed right",
        Action::MoveRight => "moved right",
        Action::MoveLeft => "moved left",
        Action::KeepBoth => "kept both",
        Action::Skip => "skipped",
    }
}

fn capital(s: &str) -> String {
    let mut c = s.chars();
    match c.next() {
        Some(f) => f.to_uppercase().collect::<String>() + c.as_str(),
        None => String::new(),
    }
}

/// Text from outside (names) as the window shows it (`format::shown`: no controls, bidi
/// overrides or zero-width characters).
fn clean(s: &str) -> String {
    crate::format::shown(s)
}

/// What Sync asks about before it starts (None: nothing): a side emptied together with its
/// VibeSync folder (window round 1), and the safety stop; nothing once "sync anyway" was said.
pub(crate) fn ask_text(s: &Shown) -> Option<String> {
    ask(s).map(|(t, _)| t)
}

/// `ask_text`, and whether the safety stop is part of it (its "old versions" words apply only
/// then: a pure copy-back replaces or removes nothing). The emptied side's count is what the plan
/// copies into it now (rows the person changed counted as they are now; none: not said).
pub(crate) fn ask(s: &Shown) -> Option<(String, bool)> {
    if s.hold_ok {
        return None;
    }
    let mut parts = Vec::new();
    if let Some(sd) = s.emptied {
        let n = crate::run::copies_into(&s.plan, sd);
        if n > 0 {
            parts.push(crate::run::emptied_text(sd, n));
        }
    }
    let hold = s.plan.check();
    if let Some(h) = &hold {
        parts.push(hold_text(h));
    }
    (!parts.is_empty()).then(|| (parts.join(" "), hold.is_some()))
}

pub(crate) fn hold_text(h: &Hold) -> String {
    let part = |side: &str, (rm, rep): (u64, u64)| match (rm, rep) {
        (r, 0) => format!("remove {} on the {side}", files(r)),
        (0, c) => format!("replace {} on the {side}", files(c)),
        (r, c) => format!("remove {} and replace {} on the {side}", count(r), files(c)),
    };
    let mut parts = Vec::new();
    if let Some(l) = h.left {
        parts.push(part("left", l));
    }
    if let Some(r) = h.right {
        parts.push(part("right", r));
    }
    format!("This sync would {}.", parts.join(" and "))
}

/// The table's rows, made only for the rows on screen (the list asks for those).
pub struct SyncModel {
    view: Rc<RefCell<TableView>>,
    notify: ModelNotify,
}

impl SyncModel {
    pub fn new(view: Rc<RefCell<TableView>>) -> SyncModel {
        SyncModel { view, notify: ModelNotify::default() }
    }

    pub fn reset(&self) {
        self.notify.reset();
    }
}

impl Model for SyncModel {
    type Data = SyncRow;

    fn row_count(&self) -> usize {
        self.view.borrow().visible.len()
    }

    fn row_data(&self, vi: usize) -> Option<SyncRow> {
        let v = self.view.borrow();
        let s = v.shown.as_ref()?;
        let i = *v.visible.get(vi)? as usize;
        Some(row_of(s, i, &*v.zone, v.selected.contains(&(i as u32)), v.cursor == Some(i as u32)))
    }

    fn model_tracker(&self) -> &dyn ModelTracker {
        &self.notify
    }
}

fn row_of(s: &Shown, i: usize, zone: &dyn Zone, selected: bool, cursor: bool) -> SyncRow {
    let p = &s.plan;
    let r = &p.rows[i];
    let whole = !r.dir && [r.l, r.r].iter().flatten().any(|e| e.kind == Kind::Dir);
    let kind = if r.shape == Shape::Special { 3 } else if r.dir { 1 } else if whole { 2 } else { 0 };
    let cell = |side: Side| -> (String, String, String) {
        match r.ent(side) {
            None if r.rec != NONE => (String::new(), String::new(), "deleted".into()),
            None => (String::new(), String::new(), "—".into()),
            Some(e) => match e.kind {
                Kind::Dir if r.dir => (String::new(), String::new(), "folder".into()),
                Kind::Dir => {
                    let (f, b) = p.files_of(i, side);
                    (String::new(), String::new(), format!("folder · {} · {}", files(f), bytes(b)))
                }
                Kind::Link => (String::new(), String::new(), "link".into()),
                Kind::Placeholder => (String::new(), String::new(), "online only".into()),
                Kind::BadName => (String::new(), String::new(), "name not valid".into()),
                Kind::File => (bytes(e.size), crate::format::stamp(zone, crate::time::ticks_to_unix(e.mtime)), String::new()),
            },
        }
    };
    let (ls, lt, ln) = cell(Side::Left);
    let (rs, rt, rn) = cell(Side::Right);
    let out = s.outcomes.as_ref().map(|o| o.get(i)).unwrap_or(Done::Pending);
    let e = r.effective;
    let unresolved = r.conflict && r.chosen.is_none();
    let (action, text, outcome) = if let (Action::Same, Some(side)) = (e, r.case_fix) {
        let (code, now, then) = if side == Side::Right { (5, "rename right", "renamed right") } else { (6, "rename left", "renamed left") };
        match out {
            Done::Done => (code, then.to_string(), 1),
            Done::Failed => (code, "failed".into(), 2),
            _ => (code, now.to_string(), 0),
        }
    } else if e == Action::Same {
        (if r.shape == Shape::DirBoth { 10 } else { 0 }, if r.shape == Shape::DirBoth { String::new() } else { "same".into() }, 0)
    } else {
        match out {
            Done::Done => (action_code(e), past(e).to_string(), 1),
            Done::Failed => (action_code(e), "failed".into(), 2),
            Done::Left => (8, if e == Action::Skip { "skipped".into() } else { "left alone".into() }, 3),
            Done::Pending if unresolved => (9, "conflict".into(), 0),
            Done::Pending => (action_code(e), present(e).to_string(), 0),
        }
    };
    // The row's story, in words.
    let mut tip: Vec<String> = Vec::new();
    if r.why != Why::Same && r.why != Why::LeftAlone {
        tip.push(capital(r.why.text()) + ".");
    }
    if let Some(n) = p.notes.get(&(i as u32)) {
        tip.push(clean(n));
    }
    if let Some(&from) = p.partner.get(&(i as u32)) {
        tip.push(format!("From {}.", clean(&p.rel(from as usize))));
    }
    if let Some(side) = r.case_fix {
        let other = p.other_names.get(&(i as u32)).map(|o| o.to_string()).unwrap_or_default();
        let (to, on) = match side {
            Side::Right => (r.name.to_string(), "right"),
            Side::Left => (other, "left"),
        };
        tip.push(format!("Its name on the {on} becomes {}.", clean(&to)));
    }
    if matches!(e, Action::CopyRight | Action::CopyLeft) && !r.dir && r.shape == Shape::FileBoth {
        tip.push(format!("The {}'s copy is kept as an old version.", if e == Action::CopyRight { "right" } else { "left" }));
    }
    if let Some(w) = s.outcomes.as_ref().and_then(|o| o.why(i)) {
        tip.push(capital(&w) + ".");
    }
    let legal = !p.legal(i).is_empty() || (r.shape == Shape::DirBoth && !p.below(i).is_empty());
    SyncRow {
        kind,
        name: clean(&if r.dir { p.rel(i) } else { r.name.to_string() }).into(),
        folder: SharedString::new(),
        l_size: ls.into(),
        l_time: lt.into(),
        l_note: ln.into(),
        l_changed: side_changed(r.why, Side::Left),
        r_size: rs.into(),
        r_time: rt.into(),
        r_note: rn.into(),
        r_changed: side_changed(r.why, Side::Right),
        action,
        action_text: text.into(),
        chosen: r.chosen.is_some(),
        can_change: legal && s.outcomes.is_none() && !s.stale,
        outcome,
        tip: tip.join(" ").into(),
        a11y: clean(&p.rel(i)).into(),
        selected,
        cursor,
    }
}

// The menu's icons (the same paths as ui/parts.slint's and the design system's).
const ICON_CHECK: &str = "M 3 8.5 L 6.5 12 L 14 4.5";

fn icon_of(a: Action) -> &'static str {
    match a {
        Action::CopyRight => "M 2 8.5 L 14 8.5 M 10 4.5 L 14 8.5 L 10 12.5",
        Action::CopyLeft => "M 15 8.5 L 3 8.5 M 7 4.5 L 3 8.5 L 7 12.5",
        Action::RemoveLeft | Action::RemoveRight => "M 4 4 L 13 13 M 13 4 L 4 13",
        Action::MoveRight => "M 2 3.5 L 6.5 3.5 L 6.5 11.5 L 14 11.5 M 10.5 8 L 14 11.5 L 10.5 15",
        Action::MoveLeft => "M 15 3.5 L 10.5 3.5 L 10.5 11.5 L 3 11.5 M 6.5 8 L 3 11.5 L 6.5 15",
        Action::KeepBoth => "M 2 5.5 L 14 5.5 M 11 2.5 L 14 5.5 L 11 8.5 M 15 11.5 L 3 11.5 M 6 8.5 L 3 11.5 L 6 14.5",
        Action::Skip => "M 4 8.5 L 13 8.5",
        Action::Same => "M 3 6.5 L 14 6.5 M 3 10.5 L 14 10.5",
    }
}

fn menu_label(a: Action, r: &crate::plan::Row) -> String {
    let inside = if r.dir { ", with everything inside" } else { "" };
    match (a, r.why) {
        (Action::CopyRight, Why::ChangedLeftDeletedRight) => "Keep the change (copy it right)".to_string(),
        (Action::RemoveLeft, Why::ChangedLeftDeletedRight) => "Keep the deletion (remove it left)".to_string(),
        (Action::CopyLeft, Why::DeletedLeftChangedRight) => "Keep the change (copy it left)".to_string(),
        (Action::RemoveRight, Why::DeletedLeftChangedRight) => "Keep the deletion (remove it right)".to_string(),
        (Action::CopyRight, _) if r.conflict || r.shape == Shape::Clash => "Keep the left's (copy it right)".to_string(),
        (Action::CopyLeft, _) if r.conflict || r.shape == Shape::Clash => "Keep the right's (copy it left)".to_string(),
        (Action::CopyRight, _) => format!("Copy to the right{inside}"),
        (Action::CopyLeft, _) => format!("Copy to the left{inside}"),
        (Action::RemoveLeft, _) => format!("Remove from the left{inside}"),
        (Action::RemoveRight, _) => format!("Remove from the right{inside}"),
        (Action::MoveRight, _) => "Move it on the right too".to_string(),
        (Action::MoveLeft, _) => "Move it on the left too".to_string(),
        (Action::KeepBoth, _) => "Keep both (the older one renamed)".to_string(),
        (Action::Skip, _) => format!("Skip{inside}"),
        (Action::Same, _) => "Same".to_string(),
    }
}

fn entry(label: impl Into<SharedString>, icon: &str, disabled: bool) -> MenuEntry {
    MenuEntry { label: label.into(), icon: icon.into(), shortcut: SharedString::new(), danger: false, separator: false, disabled }
}

fn separator() -> MenuEntry {
    MenuEntry { label: SharedString::new(), icon: SharedString::new(), shortcut: SharedString::new(), danger: false, separator: true, disabled: true }
}

impl App {
    /// The totals strip (also the filter), the placeholder, the cursor.
    pub(crate) fn refresh_table(&self, ui: &AppWindow) {
        let v = self.view.borrow();
        let mut totals: Vec<(Total, Filter)> = Vec::new();
        let mut add = |label: String, action: i32, f: Filter| totals.push((Total { label: label.into(), action, on: v.filter == f }, f));
        if let Some(s) = v.shown.as_ref() {
            let t = s.plan.totals();
            add("All changes".into(), -1, Filter::Changes);
            if t.to_right > 0 {
                add(format!("{} · {}", files(t.to_right), bytes(t.to_right_bytes)), 1, Filter::ToRight);
            }
            if t.to_left > 0 {
                add(format!("{} · {}", files(t.to_left), bytes(t.to_left_bytes)), 2, Filter::ToLeft);
            }
            let rm = t.remove_left + t.remove_right;
            if rm > 0 {
                add(format!("{} to remove", count(rm)), 3, Filter::Remove);
            }
            if t.moves > 0 {
                add(if t.moves == 1 { "1 move".into() } else { format!("{} moves", count(t.moves)) }, 5, Filter::Moves);
            }
            let all = s.plan.rows.iter().filter(|r| r.conflict).count() as u64;
            if all > 0 {
                let label = match t.conflicts {
                    0 if all == 1 => "1 conflict, chosen".to_string(),
                    0 => format!("{} conflicts, chosen", count(all)),
                    1 => "1 conflict".to_string(),
                    n => format!("{} conflicts", count(n)),
                };
                add(label, 9, Filter::Conflicts);
            }
            if t.skipped > 0 {
                add(format!("{} skipped", count(t.skipped)), 8, Filter::Skipped);
            }
            let failed = s.not_synced_rows();
            if failed > 0 {
                add(format!("{} not synced", count(failed)), -3, Filter::Failed);
            }
            if t.same > 0 {
                add(format!("{} same", count(t.same)), 0, Filter::Same);
            }
            add("Everything".into(), -2, Filter::All);
        }
        let items: Vec<Total> = totals.iter().map(|(t, _)| t.clone()).collect();
        super::sync_model(&ui.get_totals(), items, |m| ui.set_totals(m));
        let (text, error, offer) = if matches!(*self.work.borrow(), super::Work::Comparing { .. }) {
            ("Comparing both folders…".to_string(), false, false)
        } else if let Some(e) = self.error.borrow().as_ref() {
            (e.clone(), true, true)
        } else {
            match v.shown.as_ref() {
                None => ("Compare to see every change a sync would make. Nothing is changed until you press Sync.".to_string(), false, true),
                Some(s) if v.visible.is_empty() && v.filter == Filter::Changes && s.outcomes.is_none() => ("Both folders are the same: nothing to sync.".to_string(), false, false),
                Some(_) if v.visible.is_empty() => ("Nothing here.".to_string(), false, false),
                Some(_) => (String::new(), false, false),
            }
        };
        ui.set_placeholder(crate::format::shown(&text).into());
        ui.set_placeholder_error(error);
        ui.set_offer_compare(offer && self.current().is_some());
        let cur = v.cursor.and_then(|c| v.index_of(c)).map(|i| i as i32).unwrap_or(-1);
        ui.set_cursor_index(cur);
    }

    fn filters(&self) -> Vec<Filter> {
        // The same list `refresh_table` makes, in its order.
        let Some(ui) = self.ui() else { return vec![] };
        let n = ui.get_totals().row_count();
        let v = self.view.borrow();
        let Some(s) = v.shown.as_ref() else { return vec![] };
        let t = s.plan.totals();
        let mut f = vec![Filter::Changes];
        if t.to_right > 0 {
            f.push(Filter::ToRight);
        }
        if t.to_left > 0 {
            f.push(Filter::ToLeft);
        }
        if t.remove_left + t.remove_right > 0 {
            f.push(Filter::Remove);
        }
        if t.moves > 0 {
            f.push(Filter::Moves);
        }
        if s.plan.rows.iter().any(|r| r.conflict) {
            f.push(Filter::Conflicts);
        }
        if t.skipped > 0 {
            f.push(Filter::Skipped);
        }
        if s.not_synced_rows() > 0 {
            f.push(Filter::Failed);
        }
        if t.same > 0 {
            f.push(Filter::Same);
        }
        f.push(Filter::All);
        debug_assert_eq!(f.len(), n);
        f
    }

    pub(crate) fn total_picked(&self, i: i32) {
        let Some(&f) = self.filters().get(i.max(0) as usize) else { return };
        self.set_filter(f);
    }

    pub(crate) fn set_filter(&self, f: Filter) {
        {
            let mut v = self.view.borrow_mut();
            v.filter = f;
            v.refilter();
        }
        self.model.reset();
        self.refresh();
    }

    pub(crate) fn show_failures(&self) {
        self.set_filter(Filter::Failed);
    }

    // ---------- selecting ----------

    pub(crate) fn row_pressed(&self, vi: usize, ctrl: bool, shift: bool) {
        {
            let mut v = self.view.borrow_mut();
            let Some(&row) = v.visible.get(vi) else { return };
            let anchor = v.anchor.and_then(|a| v.index_of(a));
            if shift {
                let a = anchor.unwrap_or(vi);
                let (lo, hi) = (a.min(vi), a.max(vi));
                if !ctrl {
                    v.selected.clear();
                }
                let rows: Vec<u32> = v.visible[lo..=hi].to_vec();
                v.selected.extend(rows);
            } else if ctrl {
                if !v.selected.remove(&row) {
                    v.selected.insert(row);
                }
            } else {
                v.selected.clear();
                v.selected.insert(row);
            }
            v.cursor = Some(row);
            if !shift {
                v.anchor = Some(row);
            }
        }
        self.model.reset();
        if let Some(ui) = self.ui() {
            self.refresh_table(&ui);
        }
    }

    pub(crate) fn list_key(&self, t: &str, ctrl: bool, shift: bool, page: usize) -> bool {
        use slint::platform::Key;
        let is = |k: Key| {
            let c: char = k.into();
            t.chars().eq(std::iter::once(c))
        };
        let n = self.view.borrow().visible.len();
        if n == 0 {
            return false;
        }
        if t == " " {
            if self.busy() {
                return true;
            }
            let targets: Vec<usize> = {
                let v = self.view.borrow();
                let mut t: Vec<usize> = v.selected.iter().map(|&i| i as usize).collect();
                if t.is_empty()
                    && let Some(c) = v.cursor
                {
                    t.push(c as usize);
                }
                t
            };
            self.edit_plan(|p| {
                for i in targets {
                    p.cycle(i);
                }
            });
            return true;
        }
        if ctrl && (t == "a" || t == "A") {
            {
                let mut v = self.view.borrow_mut();
                v.selected = v.visible.iter().copied().collect();
            }
            self.model.reset();
            return true;
        }
        let cur = {
            let v = self.view.borrow();
            v.cursor.and_then(|c| v.index_of(c))
        };
        let target = if is(Key::DownArrow) {
            cur.map_or(0, |c| (c + 1).min(n - 1))
        } else if is(Key::UpArrow) {
            cur.map_or(0, |c| c.saturating_sub(1))
        } else if is(Key::PageDown) {
            cur.map_or(0, |c| (c + page).min(n - 1))
        } else if is(Key::PageUp) {
            cur.map_or(0, |c| c.saturating_sub(page))
        } else if is(Key::Home) {
            0
        } else if is(Key::End) {
            n - 1
        } else {
            return false;
        };
        self.row_pressed(target, false, shift);
        let seq = {
            let mut v = self.view.borrow_mut();
            v.scroll_seq += 1;
            v.scroll_seq
        };
        if let Some(ui) = self.ui() {
            ui.set_cursor_index(target as i32);
            ui.set_scroll_seq(seq);
        }
        true
    }

    /// Change the plan on screen (only when nothing holds it: not during or after a sync).
    pub(crate) fn edit_plan(&self, f: impl FnOnce(&mut Plan)) -> bool {
        let done = {
            let mut v = self.view.borrow_mut();
            let Some(s) = v.shown.as_mut() else { return false };
            if s.outcomes.is_some() || s.stale || self.busy() {
                return false;
            }
            match Arc::get_mut(&mut s.plan) {
                Some(p) => {
                    f(p);
                    // What was said yes to is not this plan any more.
                    s.hold_ok = false;
                    true
                }
                None => false,
            }
        };
        if done {
            self.model.reset();
            self.refresh();
        }
        done
    }

    // ---------- the action menu ----------

    pub(crate) fn menu_asked(&self, vi: usize) {
        let entries = {
            let mut v = self.view.borrow_mut();
            let Some(&row) = v.visible.get(vi) else { return };
            let Some(s) = v.shown.as_ref() else { return };
            let p = &s.plan;
            let i = row as usize;
            let r = &p.rows[i];
            let mut entries = Vec::new();
            let mut choices = Vec::new();
            let head = if r.why == Why::LeftAlone { p.notes.get(&row).cloned().unwrap_or_default() } else { capital(r.why.text()) };
            if !head.is_empty() && r.why != Why::Same {
                entries.push(entry(clean(&head), "", true));
                choices.push(Choice::Nothing);
                entries.push(separator());
                choices.push(Choice::Nothing);
            }
            let own = r.own();
            for a in p.legal(i) {
                entries.push(entry(menu_label(a, r), if a == own { ICON_CHECK } else { icon_of(a) }, false));
                choices.push(Choice::Set(a));
            }
            if r.chosen.is_some() {
                entries.push(separator());
                choices.push(Choice::Nothing);
                entries.push(entry(format!("As planned: {}", present(r.proposed)), "", false));
                choices.push(Choice::Reset);
            }
            if r.shape == Shape::DirBoth {
                entries.push(entry("Skip everything inside", icon_of(Action::Skip), false));
                choices.push(Choice::Inside(Some(Action::Skip)));
                entries.push(entry("Everything inside as planned", "", false));
                choices.push(Choice::Inside(None));
            }
            v.menu_row = Some(row);
            v.menu = choices;
            entries
        };
        if let Some(ui) = self.ui() {
            ui.set_menu_entries(ModelRc::new(VecModel::from(entries)));
        }
    }

    pub(crate) fn menu_picked(&self, k: usize) {
        let (choice, targets) = {
            let v = self.view.borrow();
            let (Some(row), Some(&c)) = (v.menu_row, v.menu.get(k)) else { return };
            // On a row that is part of a selection, the choice goes to the whole selection.
            let t: Vec<usize> = if v.selected.contains(&row) && v.selected.len() > 1 { v.selected.iter().map(|&i| i as usize).collect() } else { vec![row as usize] };
            (c, t)
        };
        self.edit_plan(|p| {
            for i in targets {
                match choice {
                    Choice::Set(a) => {
                        p.set(i, a);
                    }
                    Choice::Reset => p.reset(i),
                    Choice::Inside(a) if p.rows[i].dir => p.set_inside(i, a),
                    _ => {}
                }
            }
        });
    }

    // ---------- for the tests ----------

    /// The rows on screen, as the table shows them.
    pub fn table_rows(&self) -> Vec<SyncRow> {
        (0..self.model.row_count()).filter_map(|i| self.model.row_data(i)).collect()
    }

    pub fn table_filter(&self) -> Filter {
        self.view.borrow().filter
    }
}
