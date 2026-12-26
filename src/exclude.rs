//! Exclusions: folder names and file patterns, matched at any depth, case-insensitive, with `*`
//! and `?` wildcards. A pattern with a backslash in it is a path from the source folder instead
//! (`build\out`), for the one folder that must go but whose name is too common to exclude
//! everywhere.

/// Always skipped, at any depth: what Windows itself keeps in every drive and folder.
pub const DEFAULTS: [&str; 6] = ["$RECYCLE.BIN", "System Volume Information", "Thumbs.db", "desktop.ini", "~$*", "*.tmp"];

/// The rebuildable folders a developer's projects are full of (one click in the job form).
/// Not `.git`: that is source history and must be backed up.
pub const DEVELOPER: [&str; 10] = ["node_modules", "target", "dist", ".next", ".svelte-kit", ".cache", "__pycache__", ".vite", ".turbo", "coverage"];

#[link(name = "ntdll")]
unsafe extern "system" {
    fn RtlUpcaseUnicodeChar(c: u16) -> u16;
}

/// The case-blind key two names are the same file on: each UTF-16 unit through Windows' own
/// upcase table (RtlUpcaseUnicodeChar, which NTFS's matches; locale-free). Rust's Unicode upper
/// case is not that table (it folds ς/Σ and ı/I that NTFS keeps apart). One unit
/// to one, so `ß` stays `ß`; surrogates map to themselves, so pairs survive.
pub fn fold(s: &str) -> String {
    if s.is_ascii() {
        return s.to_ascii_uppercase();
    }
    let up: Vec<u16> = s.encode_utf16().map(|u| if u < 0x80 { (u as u8).to_ascii_uppercase() as u16 } else { unsafe { RtlUpcaseUnicodeChar(u) } }).collect();
    String::from_utf16_lossy(&up)
}

/// `*` any run of characters, `?` exactly one; both sides already folded.
fn wild(p: &[char], s: &[char]) -> bool {
    // Iterative with one backtrack point: linear enough for names.
    let (mut pi, mut si) = (0, 0);
    let mut star: Option<(usize, usize)> = None;
    while si < s.len() {
        if pi < p.len() && (p[pi] == '?' || p[pi] == s[si]) {
            pi += 1;
            si += 1;
        } else if pi < p.len() && p[pi] == '*' {
            star = Some((pi, si));
            pi += 1;
        } else if let Some((sp, ss)) = star {
            pi = sp + 1;
            si = ss + 1;
            star = Some((sp, ss + 1));
        } else {
            return false;
        }
    }
    while pi < p.len() && p[pi] == '*' {
        pi += 1;
    }
    pi == p.len()
}

#[derive(Clone, Debug, Default)]
pub struct Exclusions {
    names: Vec<Vec<char>>,
    paths: Vec<Vec<char>>,
}

impl Exclusions {
    pub fn new<S: AsRef<str>>(patterns: &[S]) -> Exclusions {
        let mut e = Exclusions::default();
        for p in patterns {
            let p = p.as_ref().trim().replace('/', "\\");
            let p = p.trim_matches('\\');
            if p.is_empty() {
                continue;
            }
            let f: Vec<char> = fold(p).chars().collect();
            if p.contains('\\') { e.paths.push(f) } else { e.names.push(f) }
        }
        e
    }

    /// Is the entry `name`, at `rel` (its path from the source folder, `a\b\name`), left out?
    pub fn excludes(&self, rel: &str, name: &str) -> bool {
        self.excludes_by(|| fold(name), || fold(rel))
    }

    /// The planner already has the folded name. Ask for the folded path only when a
    /// path pattern still needs checking, so name-only rules need no joined path.
    pub(crate) fn excludes_by<N: AsRef<str>>(&self, name_key: impl FnOnce() -> N, path_key: impl FnOnce() -> String) -> bool {
        if !self.names.is_empty() {
            let n: Vec<char> = name_key().as_ref().chars().collect();
            if self.names.iter().any(|p| wild(p, &n)) {
                return true;
            }
        }
        if !self.paths.is_empty() {
            let r: Vec<char> = path_key().chars().collect();
            if self.paths.iter().any(|p| wild(p, &r)) {
                return true;
            }
        }
        false
    }
}

/// A pattern the job form accepts: something to match, nothing Windows cannot have in a name.
pub fn valid_pattern(p: &str) -> Result<String, String> {
    let t = p.trim().replace('/', "\\");
    let t = t.trim_matches('\\').to_string();
    if t.is_empty() {
        return Err("Type a folder name or a file pattern.".into());
    }
    if t.chars().any(|c| matches!(c, '<' | '>' | ':' | '"' | '|') || (c as u32) < 32) {
        return Err(format!("\"{t}\" has a character no file name can have."));
    }
    if t.split('\\').any(|part| part.is_empty() || part == "." || part == "..") {
        return Err(format!("\"{t}\" is not a name or a path inside the source."));
    }
    if t.chars().all(|c| c == '*' || c == '?') {
        return Err("That would leave out everything.".into());
    }
    Ok(t)
}
