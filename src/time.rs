//! Time without a date crate: Unix seconds (UTC) for everything stored, local time only for what
//! people read (run names, "today at 14:00", the daily schedule). Civil-date arithmetic is pure;
//! the local zone comes from Windows (`WindowsZone`) or, in tests, a fixed rule (`EuZone`).

/// Seconds since 1970-01-01 UTC, now.
pub fn now() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or(0)
}

/// FILETIME ticks (100 ns since 1601) between 1601 and 1970.
pub const EPOCH_TICKS: u64 = 116_444_736_000_000_000;
pub const TICKS_PER_SEC: u64 = 10_000_000;

pub fn ticks_to_unix(t: u64) -> i64 {
    (t as i64 - EPOCH_TICKS as i64).div_euclid(TICKS_PER_SEC as i64)
}

pub fn unix_to_ticks(s: i64) -> u64 {
    (s * TICKS_PER_SEC as i64 + EPOCH_TICKS as i64).max(0) as u64
}

/// Days since 1970-01-01 of a proleptic Gregorian date (Howard Hinnant's algorithm).
pub fn days_from_civil(y: i64, m: u32, d: u32) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let mp = (m as i64 + 9) % 12;
    let doy = (153 * mp + 2) / 5 + d as i64 - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

/// The date of a day number (inverse of `days_from_civil`).
pub fn civil_from_days(z: i64) -> (i64, u32, u32) {
    let z = z + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    (if m <= 2 { yoe + era * 400 + 1 } else { yoe + era * 400 }, m, d)
}

/// 0 = Sunday .. 6 = Saturday.
pub fn weekday(days: i64) -> u32 {
    (days + 4).rem_euclid(7) as u32
}

/// A local wall-clock moment.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Local {
    pub year: i64,
    pub month: u32,
    pub day: u32,
    pub hour: u32,
    pub minute: u32,
    pub second: u32,
    /// Days since 1970-01-01 of this local date.
    pub days: i64,
}

impl Local {
    /// Local wall-clock seconds as if they were UTC (what `Zone::to_utc` takes).
    pub fn wall(&self) -> i64 {
        self.days * 86_400 + (self.hour * 3600 + self.minute * 60 + self.second) as i64
    }

    pub fn from_wall(w: i64) -> Local {
        let days = w.div_euclid(86_400);
        let s = w.rem_euclid(86_400) as u32;
        let (year, month, day) = civil_from_days(days);
        Local { year, month, day, hour: s / 3600, minute: s / 60 % 60, second: s % 60, days }
    }
}

/// A time zone: the offset from UTC (seconds east) in force at a UTC instant.
pub trait Zone {
    fn offset(&self, utc: i64) -> i64;

    fn local(&self, utc: i64) -> Local {
        Local::from_wall(utc + self.offset(utc))
    }

    /// Every UTC instant that shows this local wall time: one normally, two in a fall-back
    /// hour, none in a spring-forward gap. Earliest first.
    fn to_utc(&self, wall: i64) -> Vec<i64> {
        let mut out: Vec<i64> = Vec::new();
        for probe in [wall - 50_400, wall, wall + 50_400] {
            let o = self.offset(probe);
            let u = wall - o;
            if self.offset(u) == o && !out.contains(&u) {
                out.push(u);
            }
        }
        out.sort();
        out
    }

    /// The instant the clock jumps over `wall` (a spring-forward gap): the first UTC second
    /// whose local time is past it.
    fn gap_end(&self, wall: i64) -> i64 {
        // Under the offsets around it, `wall` maps to [lo, hi]; the jump is in between.
        let (a, b) = (self.offset(wall - 86_400), self.offset(wall + 86_400));
        let (mut lo, mut hi) = (wall - a.max(b), wall - a.min(b));
        while hi - lo > 1 {
            let mid = lo + (hi - lo) / 2;
            if mid + self.offset(mid) > wall { hi = mid } else { lo = mid }
        }
        hi
    }
}

/// Windows' own idea of local time (the current zone with its historical DST rules).
pub struct WindowsZone;

impl Zone for WindowsZone {
    fn offset(&self, utc: i64) -> i64 {
        use windows_sys::Win32::Foundation::{FILETIME, SYSTEMTIME};
        use windows_sys::Win32::System::Time::{FileTimeToSystemTime, SystemTimeToFileTime, SystemTimeToTzSpecificLocalTimeEx};
        let t = unix_to_ticks(utc);
        let ft = FILETIME { dwLowDateTime: t as u32, dwHighDateTime: (t >> 32) as u32 };
        unsafe {
            let mut st: SYSTEMTIME = std::mem::zeroed();
            let mut lt: SYSTEMTIME = std::mem::zeroed();
            let mut lft: FILETIME = std::mem::zeroed();
            if FileTimeToSystemTime(&ft, &mut st) == 0
                || SystemTimeToTzSpecificLocalTimeEx(std::ptr::null(), &st, &mut lt) == 0
                || SystemTimeToFileTime(&lt, &mut lft) == 0
            {
                return 0;
            }
            let l = ((lft.dwHighDateTime as u64) << 32) | lft.dwLowDateTime as u64;
            (l as i64 - t as i64) / TICKS_PER_SEC as i64
        }
    }
}

/// Central European time with EU summer time (last Sunday of March 01:00 UTC to last Sunday of
/// October 01:00 UTC): Ted's own zone, and a fixed one for the tests.
pub struct EuZone;

impl EuZone {
    fn last_sunday(year: i64, month: u32) -> i64 {
        let last = days_from_civil(year, month + 1, 1) - 1;
        last - weekday(last) as i64
    }
}

impl Zone for EuZone {
    fn offset(&self, utc: i64) -> i64 {
        let (year, _, _) = civil_from_days(utc.div_euclid(86_400));
        let start = Self::last_sunday(year, 3) * 86_400 + 3600;
        let end = Self::last_sunday(year, 10) * 86_400 + 3600;
        if utc >= start && utc < end { 7200 } else { 3600 }
    }
}

/// A run's name: its local start time, `YYYY-MM-DD_HHMMSS` (sorts by time, safe in a path).
pub fn run_id(zone: &dyn Zone, utc: i64) -> String {
    let l = zone.local(utc);
    format!("{:04}-{:02}-{:02}_{:02}{:02}{:02}", l.year, l.month, l.day, l.hour, l.minute, l.second)
}

/// The local wall time a run id names (None if it is not one).
pub fn parse_run_id(id: &str) -> Option<Local> {
    let b = id.as_bytes();
    if b.len() != 17 || b[4] != b'-' || b[7] != b'-' || b[10] != b'_' {
        return None;
    }
    let num = |r: std::ops::Range<usize>| -> Option<u32> {
        let s = id.get(r)?;
        if s.bytes().all(|c| c.is_ascii_digit()) { s.parse().ok() } else { None }
    };
    let (y, mo, d, h, mi, s) = (num(0..4)?, num(5..7)?, num(8..10)?, num(11..13)?, num(13..15)?, num(15..17)?);
    if !(1..=12).contains(&mo) || !(1..=31).contains(&d) || h > 23 || mi > 59 || s > 59 {
        return None;
    }
    let days = days_from_civil(y as i64, mo, d);
    let l = Local::from_wall(days * 86_400 + (h * 3600 + mi * 60 + s) as i64);
    if l.month != mo || l.day != d {
        return None; // 2026-02-31
    }
    Some(l)
}
