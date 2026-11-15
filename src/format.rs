//! Numbers, sizes and times as the window says them. Every number is the measured one: counts
//! are exact (grouped with a space, "3 412"), sizes are VibeFTP's (`812 B`, `2.1 MB`), times
//! are local.

use crate::time::Zone;

/// Thousands grouped by a no-break space: "3 412", "1 204 000".
pub fn count(n: u64) -> String {
    let s = n.to_string();
    let mut out = String::with_capacity(s.len() + s.len() / 3 * 2);
    for (i, c) in s.chars().enumerate() {
        if i > 0 && (s.len() - i).is_multiple_of(3) {
            out.push('\u{a0}');
        }
        out.push(c);
    }
    out
}

/// `812 B`, `14 KB`, `2.1 MB`, `140 GB`: one decimal below 10, whole numbers above.
pub fn bytes(n: u64) -> String {
    let n = n as f64;
    if n < 1023.5 {
        return format!("{} B", n.round() as u64);
    }
    const UNITS: [&str; 4] = ["KB", "MB", "GB", "TB"];
    let mut v = n / 1024.0;
    let mut i = 0;
    while v >= 1023.5 && i < UNITS.len() - 1 {
        v /= 1024.0;
        i += 1;
    }
    if v < 10.0 { format!("{v:.1} {}", UNITS[i]) } else { format!("{} {}", v.round() as u64, UNITS[i]) }
}

/// "1 file", "3 412 files".
pub fn files(n: u64) -> String {
    if n == 1 { "1 file".into() } else { format!("{} files", count(n)) }
}

/// How long ago, in words: "just now", "12 minutes ago", "3 hours ago", "yesterday", "4 days ago".
pub fn ago(zone: &dyn Zone, then: i64, now: i64) -> String {
    let d = (now - then).max(0);
    if d < 60 {
        return "just now".into();
    }
    if d < 3600 {
        let m = d / 60;
        return if m == 1 { "a minute ago".into() } else { format!("{m} minutes ago") };
    }
    let days = zone.local(now).days - zone.local(then).days;
    if d < 24 * 3600 || days == 0 {
        let h = d / 3600;
        return if h == 1 { "an hour ago".into() } else { format!("{h} hours ago") };
    }
    if days == 1 {
        return "yesterday".into();
    }
    format!("{days} days ago")
}

/// A local moment in the near future or past, as short as it can be said: "14:00" (today),
/// "tomorrow 03:00", "Mon 03:00" (this week), "2026-11-02 03:00".
pub fn at(zone: &dyn Zone, t: i64, now: i64) -> String {
    let l = zone.local(t);
    let today = zone.local(now).days;
    let hm = format!("{:02}:{:02}", l.hour, l.minute);
    match l.days - today {
        0 => hm,
        1 => format!("tomorrow {hm}"),
        -1 => format!("yesterday {hm}"),
        2..=6 => format!("{} {hm}", ["Sun", "Mon", "Tue", "Wed", "Thu", "Fri", "Sat"][crate::time::weekday(l.days) as usize]),
        _ => format!("{:04}-{:02}-{:02} {hm}", l.year, l.month, l.day),
    }
}

/// Full local date and time: "2026-10-19 14:05".
pub fn stamp(zone: &dyn Zone, t: i64) -> String {
    let l = zone.local(t);
    format!("{:04}-{:02}-{:02} {:02}:{:02}", l.year, l.month, l.day, l.hour, l.minute)
}

/// A run id (`2026-10-19_140509`) as people read it: "2026-10-19 14:05".
pub fn run_when(id: &str) -> String {
    match crate::time::parse_run_id(id) {
        Some(l) => format!("{:04}-{:02}-{:02} {:02}:{:02}", l.year, l.month, l.day, l.hour, l.minute),
        None => id.to_string(),
    }
}

/// The same with seconds (old versions: two can be set aside within a minute).
pub fn run_when_secs(id: &str) -> String {
    match crate::time::parse_run_id(id) {
        Some(l) => format!("{:04}-{:02}-{:02} {:02}:{:02}:{:02}", l.year, l.month, l.day, l.hour, l.minute, l.second),
        None => id.to_string(),
    }
}

/// "8 s", "3 min 20 s", "1 h 5 min".
pub fn duration(secs: i64) -> String {
    let s = secs.max(0);
    if s < 60 {
        format!("{s} s")
    } else if s < 3600 {
        if s % 60 == 0 { format!("{} min", s / 60) } else { format!("{} min {} s", s / 60, s % 60) }
    } else if s % 3600 / 60 == 0 {
        format!("{} h", s / 3600)
    } else {
        format!("{} h {} min", s / 3600, s % 3600 / 60)
    }
}

/// Cut from the middle to `max` characters: "C:\Users\ted\…\Photos\2026". Paths keep their
/// beginning (the drive) and their end (the folder that matters).
pub fn elide_middle(s: &str, max: usize) -> String {
    let n = s.chars().count();
    if n <= max {
        return s.to_string();
    }
    if max <= 1 {
        return "…".into();
    }
    let keep = max - 1;
    let head = keep / 2;
    let tail = keep - head;
    let chars: Vec<char> = s.chars().collect();
    let mut out: String = chars[..head].iter().collect();
    out.push('…');
    out.extend(&chars[n - tail..]);
    out
}

/// Text from outside (file and folder names, the reasons Windows gives, a pair's name) as the
/// window shows it: a control character becomes U+FFFD (it cannot break a line), and the other
/// invisible characters (`invisible`: bidirectional embeddings, overrides, isolates and marks,
/// zero-width characters, the soft hyphen, tag characters) are left out (they turn or hide the
/// text around them). Display only: paths handed to Windows and what is written stay raw.
pub fn shown(s: &str) -> String {
    if !s.chars().any(invisible) {
        return s.to_string();
    }
    s.chars().filter(|&c| c.is_control() || !invisible(c)).map(|c| if c.is_control() { '\u{fffd}' } else { c }).collect()
}

/// Characters that change how the text around them reads without showing themselves: controls,
/// bidirectional embeddings, overrides, isolates and marks, zero-width spaces and line
/// separators, the soft hyphen and the Unicode tag characters (U+E0000..U+E007F). The joiners
/// U+200C (ZWNJ) and U+200D (ZWJ) are not among them: emoji sequences and Persian, Arabic and
/// Indic names need them (family rule, 2026-10-20; R2-SYNC-6). The template's set
/// (VibeTemplate `text.rs`, IN-VibeSync-7).
pub fn invisible(c: char) -> bool {
    c.is_control()
        || matches!(c, '\u{00AD}' | '\u{061C}' | '\u{180E}' | '\u{200B}' | '\u{200E}' | '\u{200F}' | '\u{2028}'..='\u{202E}' | '\u{2060}'..='\u{2069}' | '\u{FEFF}' | '\u{E0000}'..='\u{E007F}')
}
