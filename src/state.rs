//! The last-sync state of a pair: for every file and folder that was the same on both sides
//! after the last sync, its path and each side's size, modified time and file id. Two-way sync
//! reads it to tell "deleted on the left" from "new on the right", and a move from a new file.
//!
//! The rule that keeps it safe: a record only ever says "this was on both sides, the same".
//! It is written only for what a sync left in sync; what was skipped, failed or not reached
//! keeps its old record (or none). A missing record can only make a file look new (copied
//! over, never removed); so a state that is lost, damaged or stale errs toward keeping files.
//!
//! The file is plain text (`%LOCALAPPDATA%\com.tedkj.vibesync\pairs\<id>\state`), written whole
//! or not at all, streamed both ways (100 000 records are ~10 MB, never held as one string).

use crate::exclude::fold;
use crate::plan::{Meta, Side};
use std::collections::HashMap;
use std::io::{BufRead, Write};
use std::path::{Path, PathBuf};

pub const NONE: u32 = u32::MAX;
const MAGIC: &str = "vibesync-state 1";

#[derive(Clone, Debug, PartialEq)]
pub struct Rec {
    /// Its path from the pair's folders, in the left's letter case.
    pub rel: Box<str>,
    /// The right's own name, when it differs from the left's in letter case.
    pub name_r: Option<Box<str>>,
    pub dir: bool,
    pub l: Meta,
    pub r: Meta,
}

impl Rec {
    pub fn name(&self) -> &str {
        self.rel.rsplit('\\').next().unwrap_or("")
    }

    pub fn name_on(&self, side: Side) -> &str {
        match side {
            Side::Left => self.name(),
            Side::Right => self.name_r.as_deref().unwrap_or(self.name()),
        }
    }

    pub fn meta(&self, side: Side) -> Meta {
        match side {
            Side::Left => self.l,
            Side::Right => self.r,
        }
    }
}

pub fn parent_of(rel: &str) -> &str {
    rel.rfind('\\').map(|i| &rel[..i]).unwrap_or("")
}

#[derive(Clone, Debug, Default)]
pub struct State {
    /// Changes with every save: a sync checks that nobody synced the pair since its compare.
    pub generation: u64,
    pub pair: String,
    /// The two folders the state is of (a pair pointed elsewhere starts over).
    pub left: String,
    pub right: String,
    pub recs: Vec<Rec>,
    /// Folded folder path -> its records.
    by_dir: HashMap<String, Vec<u32>>,
}

/// A fresh number for a save (time, process and a counter mixed; never 0).
pub fn new_gen() -> u64 {
    use std::hash::{BuildHasher, Hasher};
    static N: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let mut h = std::collections::hash_map::RandomState::new().build_hasher();
    h.write_u128(std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0));
    h.write_u32(std::process::id());
    h.write_u64(N.fetch_add(1, std::sync::atomic::Ordering::Relaxed));
    h.finish().max(1)
}

impl State {
    /// A new state of these two folders. `drive`: a portable copy's drive, whose folders are kept
    /// as `?:\...` (`pair::kept_folder`), so the state still matches after the stick gets another
    /// letter.
    pub fn new(pair: &str, left: &Path, right: &Path, drive: Option<char>) -> State {
        use crate::pair::kept_folder;
        State { generation: new_gen(), pair: pair.into(), left: kept_folder(left, drive), right: kept_folder(right, drive), ..State::default() }
    }

    /// Is this the state of these two folders (letter case aside)? A folder kept as `?:\...` is
    /// on `drive` now.
    pub fn is_of(&self, pair: &str, left: &Path, right: &Path, drive: Option<char>) -> bool {
        let at = |kept: &str| crate::portable::resolve_root(kept, drive).map(|p| p.to_string_lossy().into_owned()).unwrap_or_else(|| kept.to_string());
        self.pair == pair && fold(&at(&self.left)) == fold(&left.to_string_lossy()) && fold(&at(&self.right)) == fold(&right.to_string_lossy())
    }

    /// The same header (pair, folders, generation), no records.
    pub fn empty_like(&self) -> State {
        State { generation: self.generation, pair: self.pair.clone(), left: self.left.clone(), right: self.right.clone(), ..State::default() }
    }

    pub fn len(&self) -> usize {
        self.recs.len()
    }

    pub fn is_empty(&self) -> bool {
        self.recs.is_empty()
    }

    pub fn push(&mut self, rec: Rec) -> u32 {
        let i = self.recs.len() as u32;
        self.by_dir.entry(fold(parent_of(&rec.rel))).or_default().push(i);
        self.recs.push(rec);
        i
    }

    /// The records of a folder's entries (`dir` folded; "" is the top).
    pub fn children(&self, folded_dir: &str) -> &[u32] {
        self.by_dir.get(folded_dir).map(Vec::as_slice).unwrap_or(&[])
    }

    pub fn get(&self, rel: &str) -> Option<&Rec> {
        let key = fold(rel);
        self.children(&fold(parent_of(rel))).iter().map(|&i| &self.recs[i as usize]).find(|r| fold(&r.rel) == key)
    }

    /// Every record below `rel` (not `rel` itself), any depth.
    pub fn under(&self, rel: &str) -> Vec<u32> {
        let mut out = Vec::new();
        let mut stack = vec![fold(rel)];
        while let Some(d) = stack.pop() {
            for &i in self.children(&d) {
                out.push(i);
                let r = &self.recs[i as usize];
                if r.dir {
                    stack.push(fold(&r.rel));
                }
            }
        }
        out
    }

    pub fn write_to(&self, w: &mut impl Write) -> std::io::Result<()> {
        writeln!(w, "{MAGIC}")?;
        writeln!(w, "gen\t{}", self.generation)?;
        writeln!(w, "pair\t{}", esc(&self.pair))?;
        writeln!(w, "left\t{}", esc(&self.left))?;
        writeln!(w, "right\t{}", esc(&self.right))?;
        for r in &self.recs {
            writeln!(
                w,
                "{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}",
                if r.dir { 'D' } else { 'F' },
                esc(&r.rel),
                r.l.size,
                r.l.mtime,
                r.l.id,
                r.r.size,
                r.r.mtime,
                r.r.id,
                r.name_r.as_deref().map(esc).unwrap_or_default()
            )?;
        }
        writeln!(w, "end\t{}", self.recs.len())
    }

    /// Just the header (pair, folders, generation), no records: the first five lines.
    pub fn read_header(rd: &mut impl BufRead) -> Result<State, String> {
        let mut line = String::new();
        if !next_line(rd, &mut line)? || line != MAGIC {
            return Err("not a VibeSync state file".into());
        }
        let mut s = State::default();
        let mut header = |key: &str, line: &mut String| -> Result<String, String> {
            if !next_line(rd, line)? {
                return Err("cut short".into());
            }
            match line.split_once('\t') {
                Some((k, v)) if k == key => unesc(v),
                _ => Err(format!("expected {key}")),
            }
        };
        s.generation = header("gen", &mut line)?.parse().map_err(|_| "bad gen")?;
        s.pair = header("pair", &mut line)?;
        s.left = header("left", &mut line)?;
        s.right = header("right", &mut line)?;
        Ok(s)
    }

    pub fn read_from(rd: &mut impl BufRead) -> Result<State, String> {
        let mut s = State::read_header(rd)?;
        let mut line = String::new();
        loop {
            if !next_line(rd, &mut line)? {
                return Err("cut short (no end line)".into());
            }
            if let Some(n) = line.strip_prefix("end\t") {
                if n.parse::<usize>().ok() != Some(s.recs.len()) {
                    return Err("the record count does not match".into());
                }
                break;
            }
            let f: Vec<&str> = line.split('\t').collect();
            if f.len() != 9 || !(f[0] == "F" || f[0] == "D") {
                return Err(format!("bad line {}", s.recs.len() + 6));
            }
            let num = |t: &str| t.parse::<u64>().map_err(|_| format!("bad number in line {}", s.recs.len() + 6));
            let rel = unesc(f[1])?;
            if rel.is_empty() || rel.starts_with('\\') || rel.ends_with('\\') || rel.split('\\').any(|p| p.is_empty() || p == "." || p == "..") {
                return Err(format!("bad path in line {}", s.recs.len() + 6));
            }
            let name_r = if f[8].is_empty() { None } else { Some(unesc(f[8])?.into_boxed_str()) };
            let rec = Rec {
                rel: rel.into_boxed_str(),
                name_r,
                dir: f[0] == "D",
                l: Meta { size: num(f[2])?, mtime: num(f[3])?, id: num(f[4])? },
                r: Meta { size: num(f[5])?, mtime: num(f[6])?, id: num(f[7])? },
            };
            s.push(rec);
        }
        Ok(s)
    }
}

/// The next line, its line end taken off; false at the end of the file.
fn next_line(rd: &mut impl BufRead, line: &mut String) -> Result<bool, String> {
    line.clear();
    let n = rd.read_line(line).map_err(|e| e.to_string())?;
    while line.ends_with('\n') || line.ends_with('\r') {
        line.pop();
    }
    Ok(n > 0)
}

/// `%`, tabs and line ends in a name would break the line format: written as `%25`, `%09`, ...
fn esc(s: &str) -> String {
    if !s.contains(['%', '\t', '\n', '\r']) {
        return s.to_string();
    }
    s.replace('%', "%25").replace('\t', "%09").replace('\n', "%0A").replace('\r', "%0D")
}

fn unesc(s: &str) -> Result<String, String> {
    if !s.contains('%') {
        return Ok(s.to_string());
    }
    let mut out = String::with_capacity(s.len());
    let mut it = s.split('%');
    out.push_str(it.next().unwrap_or(""));
    for part in it {
        let code = part.get(..2).ok_or("bad escape")?;
        out.push(match code {
            "25" => '%',
            "09" => '\t',
            "0A" => '\n',
            "0D" => '\r',
            _ => return Err("bad escape".into()),
        });
        out.push_str(&part[2..]);
    }
    Ok(out)
}

pub fn path(pair_dir: &Path) -> PathBuf {
    pair_dir.join("state")
}

#[derive(Debug)]
pub enum Loaded {
    /// No state yet: the first sync.
    None,
    Some(State),
    /// The file could not be understood; it was kept aside (the message says where).
    Damaged(String),
}

/// The state, if there is one. A file that cannot be read right now (another program holds it)
/// is an error, never "no state": the caller says so rather than comparing without it. A damaged
/// one is kept aside (`load_with`, the window's way).
pub fn load(path: &Path, tries: u32) -> std::io::Result<Loaded> {
    load_with(path, tries, true)
}

/// `load`, saying whether a damaged file is kept aside (`keep_aside`: renamed to `state.broken`,
/// as the window does) or left exactly where it is (the command line, VibeSync-cli.exe, which
/// writes nothing of the window's: it only says the state is damaged).
pub fn load_with(path: &Path, tries: u32, keep_aside: bool) -> std::io::Result<Loaded> {
    let mut left = tries.max(1);
    let file = loop {
        match std::fs::File::open(path) {
            Ok(f) => break f,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Loaded::None),
            Err(e) => {
                left -= 1;
                if left == 0 {
                    return Err(e);
                }
                std::thread::sleep(std::time::Duration::from_millis(100));
            }
        }
    };
    let parsed = State::read_from(&mut std::io::BufReader::with_capacity(1 << 16, file));
    match parsed {
        Ok(s) => Ok(Loaded::Some(s)),
        Err(why) if !keep_aside => Ok(Loaded::Damaged(unkept(&why))),
        Err(why) => {
            let keep = path.with_extension("broken");
            let _ = std::fs::remove_file(&keep);
            let _ = std::fs::rename(path, &keep);
            Ok(Loaded::Damaged(format!("The last-sync state could not be read ({why}); it was kept as {}. This compare is a first sync: nothing is removed.", keep.display())))
        }
    }
}

/// A state read from `rd`, which the caller opened (and capped) itself (the command line, through
/// its guard): the state, or `Damaged` with the words for one that is left where it is. Nothing
/// is opened, renamed or written.
pub fn parse(rd: &mut impl BufRead) -> Loaded {
    match State::read_from(rd) {
        Ok(s) => Loaded::Some(s),
        Err(why) => Loaded::Damaged(unkept(&why)),
    }
}

/// What a damaged state left where it is is said as.
fn unkept(why: &str) -> String {
    format!("The last-sync state could not be read ({why}). This compare is a first sync: nothing is removed.")
}

/// Just the generation of the state on disk (0: none).
pub fn gen_on_disk(path: &Path) -> std::io::Result<u64> {
    let f = match std::fs::File::open(path) {
        Ok(f) => f,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(0),
        Err(e) => return Err(e),
    };
    let mut rd = std::io::BufReader::new(f);
    let (mut a, mut b) = (String::new(), String::new());
    rd.read_line(&mut a)?;
    rd.read_line(&mut b)?;
    Ok(b.trim_end().strip_prefix("gen\t").and_then(|g| g.parse().ok()).unwrap_or(0))
}

/// Just the header of the state on disk (`State::read_header`): None when there is none or it is
/// not one that can be read as a state.
pub fn header_on_disk(path: &Path) -> std::io::Result<Option<State>> {
    let f = match std::fs::File::open(path) {
        Ok(f) => f,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e),
    };
    Ok(State::read_header(&mut std::io::BufReader::new(f)).ok())
}

/// Whole or not at all: a temp file of this process's, then renamed over the old one.
pub fn save(path: &Path, s: &State) -> std::io::Result<()> {
    if let Some(d) = path.parent() {
        std::fs::create_dir_all(d)?;
    }
    let tmp = path.with_extension(format!("{}.tmp", std::process::id()));
    let r = (|| {
        // Made new as itself: anything left at the temporary name goes first (a
        // link there is removed itself), and a link planted again in that instant fails the save;
        // nothing is ever written through one.
        use std::os::windows::fs::OpenOptionsExt;
        let _ = std::fs::remove_file(&tmp);
        let f = std::fs::OpenOptions::new().write(true).create_new(true).custom_flags(0x0020_0000).open(&tmp)?;
        let mut w = std::io::BufWriter::with_capacity(1 << 16, f);
        s.write_to(&mut w)?;
        w.into_inner().map_err(|e| e.into_error())?.sync_all()?;
        std::fs::rename(&tmp, path)
    })();
    if r.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    r
}
