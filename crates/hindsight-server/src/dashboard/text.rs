//! Words and numbers on the dashboard, in British English as the app writes them: durations,
//! dates, counts, money, and HTML escaping.

use chrono::{DateTime, Datelike, Duration, NaiveDate, TimeZone};
use chrono_tz::Tz;

/// Escape text for HTML, in an element or a quoted attribute.
pub fn esc(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            c => out.push(c),
        }
    }
    out
}

/// Percent-encode one URL path segment or query value.
pub fn url_part(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

/// Seconds as the app shows them: `3h 05m`, `42m`.
pub fn dur(seconds: f64) -> String {
    let minutes = (seconds.max(0.0) / 60.0).floor() as u64;
    let h = minutes / 60;
    if h > 0 {
        format!("{h}h {:02}m", minutes % 60)
    } else {
        format!("{}m", minutes % 60)
    }
}

/// `1,234`.
pub fn thousands(n: u64) -> String {
    let digits = n.to_string();
    let mut out = String::new();
    for (i, c) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i) % 3 == 0 {
            out.push(',');
        }
        out.push(c);
    }
    out
}

/// `3 prompts`, `1 commit`.
pub fn plural(n: u64, word: &str) -> String {
    format!("{} {word}{}", thousands(n), if n == 1 { "" } else { "s" })
}

/// `a` as a whole percentage of `b`, or nothing when `b` is zero.
pub fn pct(a: u64, b: u64) -> Option<u64> {
    (b > 0).then(|| ((a as f64 / b as f64) * 100.0).round() as u64)
}

pub fn ratio(a: u64, b: u64) -> Option<f64> {
    (b > 0).then_some(a as f64 / b as f64)
}

/// Whole percent of `a` in `b`, 0 when `b` is zero.
pub fn share(a: u64, b: u64) -> u64 {
    pct(a, b).unwrap_or(0)
}

/// One decimal place, halves rounded up as the app's JavaScript does (`3.25` is `3.3`).
pub fn one_place(v: f64) -> String {
    format!("{:.1}", (v * 10.0).round() / 10.0)
}

pub fn compact_number(n: u64) -> String {
    let f = n as f64;
    if f >= 1e9 {
        format!("{}B", one_place(f / 1e9))
    } else if f >= 1e6 {
        format!("{}M", one_place(f / 1e6))
    } else if f >= 1e3 {
        format!("{}K", (f / 1e3).round())
    } else {
        n.to_string()
    }
}

pub fn dollars(v: f64) -> String {
    if v < 10.0 {
        format!("${v:.2}")
    } else {
        format!("${}", thousands(v.round().max(0.0) as u64))
    }
}

// ---- dates ------------------------------------------------------------------------------------

/// `YYYY-MM-DD`.
pub fn iso(d: NaiveDate) -> String {
    d.format("%Y-%m-%d").to_string()
}

pub fn parse_iso(s: &str) -> Option<NaiveDate> {
    NaiveDate::parse_from_str(s, "%Y-%m-%d").ok()
}

pub fn days_between(a: NaiveDate, b: NaiveDate) -> i64 {
    (b - a).num_days()
}

pub fn add_days(d: NaiveDate, n: i64) -> NaiveDate {
    d + Duration::days(n)
}

/// Monday of the week `d` is in.
pub fn monday(d: NaiveDate) -> NaiveDate {
    add_days(d, -i64::from(d.weekday().num_days_from_monday()))
}

/// `Fri 21 Nov`.
pub fn short_day(d: NaiveDate) -> String {
    d.format("%a %-d %b").to_string()
}

/// `Friday, 21 November`.
pub fn format_day(d: NaiveDate) -> String {
    d.format("%A, %-d %B").to_string()
}

/// `21 November`.
pub fn long_date(d: NaiveDate) -> String {
    d.format("%-d %B").to_string()
}

/// `21 Nov`.
pub fn day_month(d: NaiveDate) -> String {
    d.format("%-d %b").to_string()
}

/// The first instant of `d` in `tz` (the earliest, when a clock change skips midnight).
pub fn midnight(tz: Tz, d: NaiveDate) -> DateTime<Tz> {
    let naive = d.and_hms_opt(0, 0, 0).unwrap_or_default();
    match tz.from_local_datetime(&naive) {
        chrono::LocalResult::Single(t) | chrono::LocalResult::Ambiguous(t, _) => t,
        // Midnight doesn't exist (a zone that springs forward at 00:00): the hour after it does.
        chrono::LocalResult::None => tz
            .from_local_datetime(&(naive + Duration::hours(1)))
            .earliest()
            .unwrap_or_else(|| tz.from_utc_datetime(&naive)),
    }
}

pub fn midnight_ms(tz: Tz, d: NaiveDate) -> i64 {
    midnight(tz, d).timestamp_millis()
}

/// What the clock said at `ms` (unix ms) in `tz`.
pub fn local(tz: Tz, ms: i64) -> DateTime<Tz> {
    let utc = DateTime::from_timestamp_millis(ms).unwrap_or_default();
    utc.with_timezone(&tz)
}

/// `14:05`.
pub fn hhmm(tz: Tz, ms: i64) -> String {
    local(tz, ms).format("%H:%M").to_string()
}

/// Minutes since midnight of an `HH:MM`.
pub fn clock_minutes(s: &str) -> f64 {
    let mut parts = s.split(':').map(|p| p.parse::<f64>().unwrap_or(0.0));
    let h = parts.next().unwrap_or(0.0);
    let m = parts.next().unwrap_or(0.0);
    h * 60.0 + m
}

/// How long ago `ms` was, as the app says it.
pub fn last_active(tz: Tz, now: DateTime<Tz>, ms: Option<i64>) -> String {
    let Some(ms) = ms.filter(|&m| m > 0) else {
        return "–".into();
    };
    let min = ((now.timestamp_millis() - ms) as f64 / 60_000.0).round();
    if min < 1.0 {
        return "Just now".into();
    }
    if min < 60.0 {
        return format!("{min} min ago");
    }
    let then = local(tz, ms);
    match days_between(then.date_naive(), now.date_naive()) {
        0 => format!("{} h ago", (min / 60.0).round()),
        1 => "Yesterday".into(),
        d if d < 7 => then.format("%A").to_string(),
        _ => day_month(then.date_naive()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn durations_floor_to_the_minute() {
        assert_eq!(dur(0.0), "0m");
        assert_eq!(dur(59.0), "0m");
        assert_eq!(dur(61.0), "1m");
        assert_eq!(dur(3600.0 + 5.0 * 60.0), "1h 05m");
        assert_eq!(dur(-5.0), "0m");
    }

    #[test]
    fn numbers_read_the_british_way() {
        assert_eq!(thousands(0), "0");
        assert_eq!(thousands(1234567), "1,234,567");
        assert_eq!(plural(1, "day"), "1 day");
        assert_eq!(plural(1200, "line"), "1,200 lines");
        assert_eq!(compact_number(950), "950");
        assert_eq!(compact_number(12_400), "12K");
        assert_eq!(compact_number(3_250_000), "3.3M");
        assert_eq!(dollars(4.5), "$4.50");
        assert_eq!(dollars(1234.4), "$1,234");
    }

    #[test]
    fn dates_read_like_the_app() {
        let d = NaiveDate::from_ymd_opt(2026, 11, 20).unwrap();
        assert_eq!(short_day(d), "Fri 20 Nov");
        assert_eq!(format_day(d), "Friday, 20 November");
        assert_eq!(long_date(d), "20 November");
        assert_eq!(monday(d), NaiveDate::from_ymd_opt(2026, 11, 16).unwrap());
    }

    #[test]
    fn escaping_and_urls() {
        assert_eq!(
            esc("<a href=\"x\">&'"),
            "&lt;a href=&quot;x&quot;&gt;&amp;&#39;"
        );
        assert_eq!(url_part("my app/v2 é"), "my%20app%2Fv2%20%C3%A9");
    }

    #[test]
    fn midnight_is_local() {
        let tz: Tz = "Europe/Warsaw".parse().unwrap();
        let d = NaiveDate::from_ymd_opt(2026, 7, 1).unwrap();
        assert_eq!(midnight(tz, d).to_rfc3339(), "2026-07-01T00:00:00+02:00");
        assert_eq!(hhmm(tz, midnight_ms(tz, d) + 3_600_000), "01:00");
    }
}
