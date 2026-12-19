//! The pair dialog: new pairs and a pair's settings. Rust reads the fields, looks at the
//! folders on a worker (a share that does not answer takes ~20 s to say so), checks, and saves.

use super::{App, Msg, Pick, mode_index, mode_of};
use crate::exclude::{self, fold};
use crate::pair::{self, KEEP_CHOICES, Pair, Probe};
use crate::plan::{Compare, Side};
use crate::{Chip, ChipLine, Form, Note, ToastKind};
use slint::{ComponentHandle, ModelRc, VecModel};
use std::path::PathBuf;

#[derive(Default)]
pub(crate) struct FormState {
    /// The pair being edited (None: a new one).
    pub editing: Option<String>,
    pub exclusions: Vec<String>,
    /// The name the dialog filled in by itself (it follows the left folder until typed over),
    /// and the left folder it was made from.
    pub auto_name: String,
    pub named_for: String,
    /// What the last look at the folders was for, and its answer once it came.
    pub probe_key: String,
    pub probe: Option<Probe>,
    pub probe_wait: u64,
}

/// Chips are packed into lines this wide (the dialog's chip column).
const CHIP_ROOM: f32 = 490.0;

fn chip_width(t: &str) -> f32 {
    t.chars().count() as f32 * 7.03 + 31.0
}

pub(crate) fn pack(items: &[String]) -> Vec<ChipLine> {
    let mut lines: Vec<Vec<Chip>> = vec![];
    let mut used = CHIP_ROOM + 1.0;
    for (i, t) in items.iter().enumerate() {
        let w = chip_width(t);
        if used + 4.0 + w > CHIP_ROOM {
            lines.push(vec![]);
            used = -4.0;
        }
        used += 4.0 + w;
        lines.last_mut().unwrap().push(Chip { text: t.into(), index: i as i32 });
    }
    lines.into_iter().map(|c| ChipLine { chips: ModelRc::new(VecModel::from(c)) }).collect()
}

fn keep_index(days: u32) -> i32 {
    KEEP_CHOICES.iter().position(|&d| d == days).unwrap_or(1) as i32
}

fn probe_key(l: &std::path::Path, r: &std::path::Path) -> String {
    format!("{}\n{}", fold(&l.to_string_lossy()), fold(&r.to_string_lossy()))
}

impl App {
    /// The folders a pair may not use: this PC's known folders and VibeSync's own data folders (in
    /// both places a copy can keep them).
    fn off(&self) -> pair::Off {
        pair::Off::for_this_pc(self.place().own)
    }

    fn with_form<R>(&self, f: impl FnOnce(&Form) -> R) -> Option<R> {
        let ui = self.ui()?;
        let form = ui.global::<Form>();
        Some(f(&form))
    }

    pub(crate) fn new_pair(&self, left: Option<PathBuf>, right: Option<PathBuf>) {
        if self.syncing() {
            return;
        }
        let p = Pair { left: left.unwrap_or_default(), right: right.unwrap_or_default(), ..Pair::default() };
        self.fill_form(&p, None);
    }

    pub(crate) fn pair_settings(&self) {
        if self.busy() {
            return;
        }
        if let Some(p) = self.current() {
            let id = p.id.clone();
            self.fill_form(&p, Some(id));
        }
    }

    fn fill_form(&self, p: &Pair, editing: Option<String>) {
        let auto = if editing.is_none() && !p.left.as_os_str().is_empty() { pair::default_name(&p.left) } else { String::new() };
        let name = if editing.is_some() { p.name.clone() } else { auto.clone() };
        let named_for = if auto.is_empty() { String::new() } else { fold(&p.left.to_string_lossy()) };
        *self.form.borrow_mut() = super::form::FormState { editing: editing.clone(), exclusions: p.exclusions.clone(), auto_name: auto, named_for, ..Default::default() };
        self.with_form(|f| {
            f.set_left(p.left.display().to_string().into());
            f.set_right(p.right.display().to_string().into());
            f.set_name(name.into());
            f.set_mode(mode_index(p.mode));
            f.set_compare(if p.compare == Compare::Content { 1 } else { 0 });
            f.set_keep(keep_index(p.keep_days));
            f.set_compare_on_open(p.compare_on_open);
            f.set_editing(editing.is_some());
        });
        if let Some(ui) = self.ui() {
            ui.set_pair_dialog_open(true);
        }
        self.form_changed();
    }

    /// Escape in a field of a pair's settings: the saved text back, and the Escape goes no
    /// further (true). A field that has it, and every field of a new pair (nothing saved to put
    /// back), let it on up: the dialog cancels (false).
    pub(crate) fn field_escaped(&self, which: i32) -> bool {
        let Some(saved) = self.form.borrow().editing.clone().and_then(|id| self.pair(&id)) else { return false };
        let put_back = self
            .with_form(|f| {
                let (now, was) = match which {
                    0 => (f.get_left().to_string(), saved.left.display().to_string()),
                    1 => (f.get_right().to_string(), saved.right.display().to_string()),
                    2 => (f.get_name().to_string(), saved.name.clone()),
                    _ => return false,
                };
                if now == was {
                    return false;
                }
                let was: slint::SharedString = was.as_str().into();
                match which {
                    0 => f.set_left(was),
                    1 => f.set_right(was),
                    _ => f.set_name(was),
                }
                true
            })
            .unwrap_or(false);
        if put_back {
            self.form_changed();
        }
        put_back
    }

    pub(crate) fn close_form(&self) {
        *self.form.borrow_mut() = FormState::default();
        if let Some(ui) = self.ui() {
            ui.set_pair_dialog_open(false);
        }
    }

    /// The pair as the dialog says it, and what is wrong with its typing.
    fn form_pair(&self) -> (Pair, Vec<String>) {
        let st = self.form.borrow();
        let mut errors = Vec::new();
        let (left, right, name, mode, compare, keep, open) = self
            .with_form(|f| (f.get_left().to_string(), f.get_right().to_string(), f.get_name().to_string(), f.get_mode(), f.get_compare(), f.get_keep(), f.get_compare_on_open()))
            .unwrap_or_default();
        let mut path = |t: &str, which: &str| -> PathBuf {
            if t.trim().is_empty() {
                return PathBuf::new();
            }
            match crate::scan::normalize(t) {
                Ok(p) => p,
                Err(e) => {
                    errors.push(format!("{which}: {e}"));
                    PathBuf::new()
                }
            }
        };
        let (l, r) = (path(&left, "Left"), path(&right, "Right"));
        let base = st.editing.as_ref().and_then(|id| self.pair(id)).unwrap_or_default();
        // A new pair, or folders chosen anew: the pair is this PC's (`Pair::machine`).
        let same = |a: &std::path::Path, b: &std::path::Path| fold(&a.to_string_lossy()) == fold(&b.to_string_lossy());
        let machine = if base.id.is_empty() || !same(&l, &base.left) || !same(&r, &base.right) { self.saved_on() } else { base.machine.clone() };
        let p = Pair {
            machine,
            name: name.trim().to_string(),
            left: l,
            right: r,
            mode: mode_of(mode),
            compare: if compare == 1 { Compare::Content } else { Compare::Time },
            keep_days: KEEP_CHOICES.get(keep.max(0) as usize).copied().unwrap_or(30),
            compare_on_open: open,
            exclusions: st.exclusions.clone(),
            ..base
        };
        (p, errors)
    }

    pub(crate) fn form_changed(&self) {
        if !self.ui().is_some_and(|ui| ui.get_pair_dialog_open()) {
            return;
        }
        // The name follows the left folder until it is typed over.
        let (left_now, name_now) = self.with_form(|f| (f.get_left().to_string(), f.get_name().to_string())).unwrap_or_default();
        if let Ok(l) = crate::scan::normalize(&left_now) {
            let key = fold(&l.to_string_lossy());
            let (auto, named_for) = {
                let st = self.form.borrow();
                (st.auto_name.clone(), st.named_for.clone())
            };
            if self.form.borrow().editing.is_none() && key != named_for && (name_now.trim().is_empty() || name_now == auto) {
                let n = pair::default_name(&l);
                if n != name_now {
                    self.with_form(|f| f.set_name(n.as_str().into()));
                }
                let mut st = self.form.borrow_mut();
                st.auto_name = n;
                st.named_for = key;
            }
        }
        let (p, errors) = self.form_pair();
        if !p.left.as_os_str().is_empty() && !p.right.as_os_str().is_empty() {
            self.look(&p);
        }
        self.form_check(&p, errors);
    }

    /// Look at the folders on a worker, unless that look is already done or under way. Only the
    /// newest look counts.
    fn look(&self, p: &Pair) {
        let key = probe_key(&p.left, &p.right);
        if self.form.borrow().probe_key == key {
            return;
        }
        let seq = self.next_seq();
        let old = {
            let mut st = self.form.borrow_mut();
            st.probe_key = key;
            st.probe = None;
            std::mem::replace(&mut st.probe_wait, seq)
        };
        {
            let mut aw = self.awaited.borrow_mut();
            aw.remove(&old);
            aw.insert(seq);
        }
        let (l, r) = (p.left.clone(), p.right.clone());
        let send = self.sender();
        let off = self.off();
        std::thread::spawn(move || {
            let probe = pair::probe(&l, &r, &off);
            send(Msg::Probed { seq, probe });
        });
    }

    pub(crate) fn probed(&self, seq: u64, probe: Probe) {
        if self.form.borrow().probe_wait != seq {
            return; // the folders changed since, or the dialog closed
        }
        self.form.borrow_mut().probe = Some(probe);
        let (p, errors) = self.form_pair();
        self.form_check(&p, errors);
    }

    fn form_check(&self, p: &Pair, mut errors: Vec<String>) {
        let probe = {
            let st = self.form.borrow();
            if st.probe_key == probe_key(&p.left, &p.right) { st.probe } else { None }
        };
        let c = pair::check(p, &self.pairs.borrow(), probe.as_ref(), &self.off());
        errors.extend(c.errors);
        let both = !p.left.as_os_str().is_empty() && !p.right.as_os_str().is_empty();
        let mut notes: Vec<Note> = errors.iter().map(|e| Note { text: crate::format::shown(e).into(), kind: 2 }).collect();
        notes.extend(c.warnings.iter().map(|w| Note { text: crate::format::shown(w).into(), kind: 1 }));
        let checking = both && probe.is_none() && errors.is_empty();
        if checking {
            notes.push(Note { text: "Checking the folders…".into(), kind: 0 });
        }
        let editing = self.form.borrow().editing.clone();
        if let Some(old) = editing.as_ref().and_then(|id| self.pair(id))
            && (fold(&old.left.to_string_lossy()) != fold(&p.left.to_string_lossy()) || fold(&old.right.to_string_lossy()) != fold(&p.right.to_string_lossy()))
            && errors.is_empty()
        {
            notes.push(Note { text: "Other folders: the next sync is a first sync again (nothing is removed).".into(), kind: 1 });
        }
        let ok = errors.is_empty() && probe.is_some();
        let has_dev = exclude::DEVELOPER.iter().all(|d| self.form.borrow().exclusions.iter().any(|e| fold(e) == fold(d)));
        let chips = pack(&self.form.borrow().exclusions);
        self.with_form(|f| {
            f.set_notes(ModelRc::new(VecModel::from(notes)));
            f.set_can_save(ok);
            f.set_has_dev(has_dev);
            f.set_chips(ModelRc::new(VecModel::from(chips)));
        });
    }

    pub(crate) fn form_browse(&self, side: Side) {
        let start = self.with_form(|f| if side == Side::Left { f.get_left() } else { f.get_right() }).and_then(|t| crate::scan::normalize(&t).ok());
        self.pick(Pick::Form(side), start);
    }

    pub(crate) fn browse_empty(&self, side: Side) {
        let start = {
            let p = self.picks.borrow();
            if side == Side::Left { p.0.clone() } else { p.1.clone() }
        };
        self.pick(Pick::Empty(side), start);
    }

    fn pick(&self, what: Pick, start: Option<PathBuf>) {
        let title = match what {
            Pick::Empty(Side::Left) | Pick::Form(Side::Left) => "The left folder",
            _ => "The right folder",
        };
        let send = self.sender();
        // Only a folder on a drive of this PC: a share that does not answer would hold the picker.
        let start = crate::dialogs::local_start(start);
        self.env.shell.pick_folder(title, start, Box::new(move |path| send(Msg::Picked { what, path })));
    }

    pub(crate) fn picked(&self, what: Pick, path: Option<PathBuf>) {
        let Some(path) = path else { return };
        match what {
            Pick::Form(side) => {
                if !self.ui().is_some_and(|ui| ui.get_pair_dialog_open()) {
                    return;
                }
                let t = path.display().to_string();
                self.with_form(|f| if side == Side::Left { f.set_left(t.into()) } else { f.set_right(t.into()) });
                self.form_changed();
            }
            Pick::Empty(side) => {
                {
                    let mut p = self.picks.borrow_mut();
                    if side == Side::Left {
                        p.0 = Some(path);
                    } else {
                        p.1 = Some(path);
                    }
                }
                let both = {
                    let p = self.picks.borrow();
                    p.0.clone().zip(p.1.clone())
                };
                if let Some((l, r)) = both {
                    *self.picks.borrow_mut() = (None, None);
                    self.new_pair(Some(l), Some(r));
                }
                self.refresh();
            }
        }
    }

    pub(crate) fn chip_add(&self, t: String) {
        match exclude::valid_pattern(&t) {
            Ok(p) => {
                let dup = self.form.borrow().exclusions.iter().any(|e| fold(e) == fold(&p));
                if !dup {
                    self.form.borrow_mut().exclusions.push(p);
                }
                self.with_form(|f| f.set_chip_seq(f.get_chip_seq() + 1));
                self.form_changed();
            }
            Err(e) => self.toast(e, ToastKind::Error),
        }
    }

    pub(crate) fn chip_remove(&self, i: i32) {
        {
            let mut st = self.form.borrow_mut();
            if (0..st.exclusions.len() as i32).contains(&i) {
                st.exclusions.remove(i as usize);
            }
        }
        self.form_changed();
    }

    pub(crate) fn chip_developer(&self) {
        {
            let mut st = self.form.borrow_mut();
            for d in exclude::DEVELOPER {
                if !st.exclusions.iter().any(|e| fold(e) == fold(d)) {
                    st.exclusions.push(d.to_string());
                }
            }
        }
        self.form_changed();
    }

    pub(crate) fn form_save(&self) {
        let (mut p, errors) = self.form_pair();
        let probe = {
            let st = self.form.borrow();
            if st.probe_key == probe_key(&p.left, &p.right) { st.probe } else { None }
        };
        if !errors.is_empty() || probe.is_none() || !pair::check(&p, &self.pairs.borrow(), probe.as_ref(), &self.off()).ok() {
            return;
        }
        let editing = self.form.borrow().editing.clone();
        let mut fresh_compare = false;
        let saved = match &editing {
            Some(id) => {
                let Some(old) = self.pair(id) else { return };
                let moved = fold(&old.left.to_string_lossy()) != fold(&p.left.to_string_lossy()) || fold(&old.right.to_string_lossy()) != fold(&p.right.to_string_lossy());
                if moved {
                    self.stop_compare();
                    // The generation of the state forgotten now: a marker of it is the old sync's.
                    p.forgotten_gen = crate::state::gen_on_disk(&crate::state::path(&self.data_dir(id))).unwrap_or(0);
                    // Forgotten on purpose, in the pair's own record: a marker left in the folder
                    // that stayed is no memory of a sync from now on.
                    p.forgotten = self.now();
                }
                let replans = moved || old.mode != p.mode || old.compare != p.compare || old.exclusions != p.exclusions;
                let n = self.change_pairs(pair::Change::Put(p.clone()));
                if moved {
                    // The state is of the old folders (it says so itself, too): it goes once the
                    // pair with the new folders is in the file, never before, so a save refused
                    // (pairs.json in use) leaves the pair's last sync remembered. A read-only
                    // portable copy's store keeps its pairs in memory and removes nothing on disk
                    // (its data folder may lead elsewhere through a link).
                    self.change_pairs(pair::Change::Forget { data: self.data_dir(id), generation: p.forgotten_gen });
                    self.lasts.borrow_mut().remove(id);
                    self.last_unread.borrow_mut().remove(id);
                }
                if replans {
                    self.view.borrow_mut().clear();
                    *self.error.borrow_mut() = None;
                    self.model.reset();
                }
                n
            }
            None => {
                // Never the id of a pair this window shows, nor of one whose removal is not saved
                // yet (another VibeSync's new pairs are kept by id too: ids are random, 48 bits).
                let removing: Vec<String> = self.store.pending().into_iter().filter_map(|c| if let pair::Change::Remove { id, .. } = c { Some(id) } else { None }).collect();
                p.id = loop {
                    let id = pair::new_id();
                    if self.pair(&id).is_none() && !removing.contains(&id) {
                        break id;
                    }
                };
                p.created = self.now();
                fresh_compare = true;
                self.change_pairs(pair::Change::Put(p.clone()))
            }
        };
        self.close_form();
        if fresh_compare {
            // A new pair: the user wants to see what a sync would do.
            self.select(&p.id);
            self.compare();
        }
        // Said once it is in the file, never before.
        self.say_when_saved(saved, format!("Saved {}.", p.name));
        self.refresh();
    }

    pub(crate) fn ask_remove(&self) {
        let Some(id) = self.form.borrow().editing.clone() else { return };
        let Some(p) = self.pair(&id) else { return };
        let body = format!("The two folders stay exactly as they are, old versions included; only the pair and what it remembers of its last sync go.\n\n{}\n{}", p.left.display(), p.right.display());
        self.ask(super::Confirm::RemovePair(id), &format!("Remove {}?", p.name), body, "Remove", true);
    }

    pub(crate) fn remove_pair(&self, id: &str) {
        let name = self.pair(id).map(|p| p.name).unwrap_or_default();
        // Its own folder (last-sync state, last result) goes once the list without it is saved.
        let saved = self.change_pairs(pair::Change::Remove { id: id.to_string(), data: self.data_dir(id) });
        self.close_form();
        if self.selected.borrow().as_deref() == Some(id) {
            *self.selected.borrow_mut() = None;
            self.view.borrow_mut().clear();
            self.model.reset();
            let next = self.pairs.borrow().first().map(|p| p.id.clone());
            if let Some(n) = next {
                self.select(&n);
            }
        }
        self.say_when_saved(saved, format!("Removed {name}. Its folders are untouched."));
        self.refresh();
    }
}
