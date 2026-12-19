//! Old versions: whatever a sync would overwrite or remove on a side is first moved (a rename on
//! the same volume: instant) to `<side>\.vibesync\versions\<YYYY-MM-DD_HHMMSS>\<path>`. Pruned by
//! age after each sync, each pair only its own (the stamp's `.owner` tag names the pair).

use crate::plan::STORE_DIR;
use crate::scan::long;
use std::path::{Path, PathBuf};

pub fn store(root: &Path) -> PathBuf {
    root.join(STORE_DIR).join("versions")
}

pub fn run_dir(root: &Path, stamp: &str) -> PathBuf {
    store(root).join(stamp)
}

/// `.vibesync\versions`, side-relative.
fn versions_rel() -> String {
    format!("{STORE_DIR}\\versions")
}

/// `.vibesync` and its `versions` are real folders of the side: a link (junction, symbolic link,
/// mount point) planted at either would carry old versions, tags and markers somewhere else, so
/// it is refused, never followed. Every act on the store (tags,
/// markers, prune) holds them from the side down ([`crate::held`]) and acts through their
/// handles, so none can be swapped for a link between the check and the act either.
///
/// Our folder made hidden, as `set_aside` and the markers make it (Explorer shows the side as
/// the user's own).
pub fn hide_store(root: &Path) {
    if let Ok(p) = crate::held::pin(root, STORE_DIR, false) {
        p.hide(STORE_DIR);
    }
}

/// Is this `.owner` tag in the held `versions` folder `owner`'s? Read through the held folder,
/// never through a link, at most a marker's size (a larger one is damaged,
/// nobody's). Which file it is, if so.
fn tag_of(v: &crate::held::Pinned, tag: &str, owner: &str) -> Option<crate::held::Ident> {
    v.read_small(tag, crate::pair::SMALL_MAX).ok().filter(|(t, _)| String::from_utf8_lossy(t).trim() == owner).map(|(_, id)| id)
}

/// Move `rel` from the side into this sync's old versions (a folder moves whole), for the pair
/// `owner`: the first thing a sync sets aside on a side names the stamp's owner beside it
/// (`<stamp>.owner`, hidden), so each pair prunes only its own, whatever folder or stick it was
/// on. If an earlier step of the same sync already put something at that path, the newcomer
/// gets ` (2)`.
pub fn set_aside(root: &Path, stamp: &str, rel: &str, owner: &str) -> std::io::Result<PathBuf> {
    set_aside_in(root, stamp, rel, owner).map(|to| long(&root.join(to)))
}

/// [`set_aside`], saying where it went as a path in the side (`.vibesync\versions\...`). Every
/// folder made, the owner tag and the move itself go through the held folders' handles:
/// none can be carried outside the side by a folder changed on the way meanwhile.
pub fn set_aside_in(root: &Path, stamp: &str, rel: &str, owner: &str) -> std::io::Result<String> {
    use crate::held::{leaf, pin, pin_parents};
    // What is set aside is the side's own: not reached through a link on the way, and
    // the folders on the way held until it has moved.
    let from = pin(root, rel, false)?;
    let name = leaf(rel);
    // Nothing there: fail before making any folder (a side that vanished must not be made again
    // as an empty skeleton).
    from.exists(name)?;
    // And where it goes: `.vibesync`, `versions`, this run's `<stamp>` folder and every folder
    // under it for `rel` are real folders, none a link, made where missing and held from
    // here until the move is done.
    let to_rel = format!("{STORE_DIR}\\versions\\{stamp}\\{rel}");
    let to = pin_parents(root, &to_rel)?;
    // Our folder hidden, as the markers make it.
    pin(root, STORE_DIR, false)?.hide(STORE_DIR);
    let tags = pin(root, &format!("{STORE_DIR}\\versions\\{stamp}"), false)?;
    match tags.create_new(&format!("{stamp}.owner"), owner.as_bytes(), true) {
        Err(e) if e.kind() != std::io::ErrorKind::AlreadyExists => return Err(e),
        _ => {}
    }
    let parent = crate::state::parent_of(&to_rel);
    let mut there = name.to_string();
    for n in 2.. {
        match from.rename(name, &to, &there) {
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists && n < 10_000 => there = format!("{name} ({n})"),
            Err(e) => return Err(e),
            Ok(_) => break,
        }
    }
    Ok(crate::plan::join(parent, &there))
}

fn owner_file(root: &Path, stamp: &str) -> PathBuf {
    store(root).join(format!("{stamp}.owner"))
}

/// A sync's stamp and the `.owner` tags its claim made, side by side (`unclaim` removes
/// only those very files).
#[derive(Debug)]
pub struct Claim {
    pub stamp: String,
    tags: Vec<(PathBuf, crate::held::Ident)>,
    /// What was left alone, said for the report: a tag of ours that changed since it was made.
    pub left: Vec<String>,
}

/// This sync's stamp: now, or the first second after it that no side's old versions have yet,
/// claimed for `owner` on each side in `claim` (the sides it writes) by making its `.owner`
/// tag there, create-new: two pairs that share a folder and sync in the same second never
/// share a stamp (each would prune the other's copies on its own schedule). `look`: sides only
/// looked at (a one-way source, never written). A tag that cannot be made for another reason
/// is left to `set_aside`; the caller removes the tags of sides that got nothing (`unclaim`).
/// `.vibesync` and `versions` are made where missing (never the side), held, and the tag made
/// and, on a lost race, deleted through them.
pub fn claim_stamp(claim: &[&Path], look: &[&Path], zone: &dyn crate::time::Zone, now: i64, owner: &str) -> Claim {
    let mut t = now;
    let mut left = Vec::new();
    'next: loop {
        let id = crate::time::run_id(zone, t);
        t += 1;
        if t > now + 3600 {
            return Claim { stamp: id, tags: Vec::new(), left };
        }
        // A read: a stamp seen taken through a link only makes this sync take the next one.
        if claim.iter().chain(look).any(|r| std::fs::symlink_metadata(long(&run_dir(r, &id))).is_ok() || std::fs::symlink_metadata(long(&owner_file(r, &id))).is_ok()) {
            continue;
        }
        let tag = format!("{id}.owner");
        let mut made: Vec<(PathBuf, crate::held::Pinned, crate::held::Ident)> = Vec::new();
        for r in claim {
            // A side that went: the sync finds out itself. A link at `.vibesync` or `versions`:
            // refused, and set_aside refuses it too.
            let Ok(v) = crate::held::pin_parents(r, &format!("{}\\{tag}", versions_rel())) else { continue };
            hide_store(r);
            match v.create_new(&tag, owner.as_bytes(), true) {
                Ok(i) => made.push((r.to_path_buf(), v, i)),
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
                    // Another pair took this second meanwhile: ours go, try the next.
                    for (r, v, i) in &made {
                        if let Err(e) = v.remove_if(&tag, i)
                            && crate::held::refused(&e)
                        {
                            left.push(format!("{}: {e}", owner_file(r, &id).display()));
                        }
                    }
                    continue 'next;
                }
                Err(_) => {}
            }
        }
        return Claim { stamp: id, tags: made.into_iter().map(|(r, _, i)| (r, i)).collect(), left };
    }
}

/// A claimed side that got nothing set aside: its tag goes (and the empty versions folder, if
/// that is all there is), so a sync that replaced nothing leaves nothing behind. Only the very
/// tag `claim` made there, through the held store; a tag replaced since or a link is
/// left, and said (a [`crate::held::Refused`] error).
pub fn unclaim(root: &Path, claim: &Claim) -> std::io::Result<()> {
    let Some((_, made)) = claim.tags.iter().find(|(r, _)| r == root) else { return Ok(()) };
    let stamp = &claim.stamp;
    {
        let v = crate::held::pin_in(root, &versions_rel())?;
        // Something was set aside: the tag stays with it.
        match v.exists(stamp) {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            r => return r,
        }
        v.remove_if(&format!("{stamp}.owner"), made)?;
    }
    // The versions folder too, if it is empty (a real folder: a link is refused).
    let _ = crate::held::pin(root, &versions_rel(), false).and_then(|s| s.remove("versions", true));
    Ok(())
}

/// What a prune did: how many folders went, and what it left alone, said for the report.
#[derive(Debug, Default)]
pub struct Pruned {
    pub gone: usize,
    pub left: Vec<String>,
}

/// Does this side hold any of `owner`'s old versions? Looked at through the held store like a
/// prune; no store, or a link at `.vibesync` or `versions`, holds none.
pub fn holds_own(root: &Path, owner: &str) -> bool {
    let Ok(v) = crate::held::pin_in(root, &versions_rel()) else { return false };
    let Ok(list) = v.list() else { return false };
    list.iter().any(|e| crate::time::parse_run_id(&e.name).is_some() && tag_of(&v, &format!("{}.owner", e.name), owner).is_some())
}

/// `owner`'s version folders on this side older than `keep_days` (by their name, the sync's
/// local start) are deleted; 0 keeps everything. Folders of other pairs (or of nobody) are never
/// touched. `stop` is asked before each folder. Everything goes through the held store:
/// `.vibesync` and `versions` held from the side down and listed by handle, each tag read and
/// each folder deleted relative to them, a folder only while it is still a real folder and the
/// one listed; a store or a folder that is (or became) a link, or a folder that changed since
/// the listing, is left alone and said in `left`. Other errors (a file in use) leave the folder
/// for the next prune.
pub fn prune(root: &Path, owner: &str, keep_days: u32, today: i64, stop: &dyn Fn() -> bool) -> Pruned {
    let mut out = Pruned::default();
    if keep_days == 0 {
        return out;
    }
    let refused = |e: &std::io::Error, at: PathBuf, out: &mut Pruned| {
        if crate::held::refused(e) {
            out.left.push(format!("{}: {e}", at.display()));
        }
    };
    let v = match crate::held::pin_in(root, &versions_rel()) {
        Ok(v) => v,
        Err(e) => {
            refused(&e, store(root), &mut out);
            return out;
        }
    };
    let Ok(list) = v.list() else { return out };
    for e in list {
        if stop() {
            break;
        }
        let Some(l) = crate::time::parse_run_id(&e.name) else { continue };
        let tag = format!("{}.owner", e.name);
        let Some(tag_id) = tag_of(&v, &tag, owner) else { continue };
        if l.days >= today - keep_days as i64 {
            continue;
        }
        match v.remove_tree(&e.name, e.id) {
            Ok(()) => {
                let _ = v.remove_if(&tag, &tag_id);
                out.gone += 1;
            }
            Err(err) => refused(&err, run_dir(root, &e.name), &mut out),
        }
    }
    out
}
