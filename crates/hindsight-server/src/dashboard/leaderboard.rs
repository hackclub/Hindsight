//! The Leaderboard tab: your own place on the dark panel, then everyone who is on it,
//! ranked by time or by tokens ([`crate::leaderboard`]). The desktop app's Leaderboard page
//! (apps/desktop/src/routes/(app)/leaderboard) on the web.
//!
//! The range and what ranks people are in the address, like Usage's:
//! `/leaderboard?range=24h&by=tokens`. Bars are split as everywhere else: Hands-on, Watching and Testing
//! for time, the four kinds of token for tokens.

use std::fmt::Write;

use chrono::DateTime;
use chrono_tz::Tz;

use super::text::{dur, esc, short_day, thousands};
use super::usage::{compact, BY_PRICE};
use super::views::{head, picture, segmented};
use crate::leaderboard::{Board, By, Entry, Me, Neighbour, Range, Totals};

/// What the page is showing, and so what every link on it keeps.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Choice {
    pub range: Range,
    pub by: By,
    /// Which page of the list, from 1.
    pub page: usize,
}

impl Choice {
    /// The page's address, leaving out what's already the default.
    fn url(self) -> String {
        let mut parts = Vec::new();
        if self.range != Range::Week {
            parts.push(format!("range={}", self.range.id()));
        }
        if self.by != By::Time {
            parts.push(format!("by={}", self.by.id()));
        }
        if self.page > 1 {
            parts.push(format!("page={}", self.page));
        }
        if parts.is_empty() {
            "/leaderboard".into()
        } else {
            format!("/leaderboard?{}", parts.join("&"))
        }
    }
}

fn range_label(r: Range) -> &'static str {
    match r {
        Range::Day => "24 hours",
        Range::Week => "7 days",
    }
}

fn by_label(b: By) -> &'static str {
    match b {
        By::Time => "Time",
        By::Tokens => "Tokens",
    }
}

/// `last 7 days`.
fn over(r: Range) -> String {
    format!("last {}", range_label(r))
}

/// `12h 05m` or `3.4M`.
fn amount(by: By, n: u64) -> String {
    match by {
        By::Time => dur(n as f64),
        By::Tokens => compact(n),
    }
}

/// The parts of someone's bar, as (class, legend name, amount), in the order they're drawn.
fn parts(t: &Totals, by: By) -> Vec<(String, &'static str, u64)> {
    match by {
        By::Time => vec![
            ("hand".into(), "Hands-on", t.hands_on_s),
            ("ai".into(), "Watching", t.watching_s),
            ("test".into(), "Testing", t.testing_s),
        ],
        By::Tokens => BY_PRICE
            .iter()
            .map(|k| (format!("tk-{}", k.key()), k.label(), k.of(&t.tokens)))
            .collect(),
    }
}

/// The bar's pieces. One too thin to see at `scale` (the longest bar's amount) isn't drawn,
/// but the biggest always is, so nobody is left without a bar.
fn pieces(t: &Totals, by: By, scale: u64) -> String {
    let all = parts(t, by);
    let biggest = all.iter().map(|p| p.2).max().unwrap_or(0);
    all.iter()
        .filter(|(_, _, n)| *n > 0 && (*n == biggest || *n as f64 / scale.max(1) as f64 >= 0.006))
        .fold(String::new(), |mut out, (class, _, n)| {
            let _ = write!(
                out,
                r#"<span class="{class}" style="flex-grow:{n}"></span>"#
            );
            out
        })
}

/// `6h 10m hands-on, 2h 05m watching`: what a bar says to a pointer and a screen reader.
fn said(t: &Totals, by: By) -> String {
    parts(t, by)
        .iter()
        .filter(|(_, _, n)| *n > 0)
        .map(|(_, label, n)| {
            let n = match by {
                By::Time => dur(*n as f64),
                By::Tokens => thousands(*n),
            };
            format!("{n} {}", label.to_lowercase())
        })
        .collect::<Vec<_>>()
        .join(", ")
}

pub fn page(board: Option<&Board>, c: Choice, now: DateTime<Tz>) -> String {
    // Another range or ranking starts from its first place.
    let first = Choice { page: 1, ..c };
    let bys: Vec<(String, &str, bool)> = By::ALL
        .iter()
        .map(|b| (Choice { by: *b, ..first }.url(), by_label(*b), *b == c.by))
        .collect();
    let ranges: Vec<(String, &str, bool)> = Range::ALL
        .iter()
        .map(|r| {
            (
                Choice { range: *r, ..first }.url(),
                range_label(*r),
                *r == c.range,
            )
        })
        .collect();
    let since = c.range.start(now.to_utc()).with_timezone(&now.timezone());
    let day = short_day(since.date_naive());
    let period = match c.range {
        // A day back isn't midnight, so the hour says which day it is.
        Range::Day => format!("{day}, {} to now", since.format("%H:%M")),
        Range::Week => format!("{day} to now"),
    };
    let top = head(
        &esc(&period),
        "Leaderboard",
        &format!(
            "{}{}",
            segmented("Rank by", &bys),
            segmented("Time range", &ranges)
        ),
    );
    let Some(b) = board else {
        return format!(
            r#"{top}<p class="ds-status">The leaderboard didn’t load just now. Reload in a minute to see it.</p>"#
        );
    };
    format!("{top}{}{}", you(b), table(b))
}

/// The dark panel: your place, what it's made of, and how far the next person is either way.
fn you(b: &Board) -> String {
    let me = &b.me;
    let label = if me.listed || me.rank.is_none() {
        format!("Your place by {}, {}", b.by.id(), over(b.range))
    } else {
        format!("Where you’d be by {}, {}", b.by.id(), over(b.range))
    };
    let value = match me.rank {
        // Someone not listed isn't one of the people counted.
        Some(r) => format!(
            r#"#{r} <span class="of">of {}</span>"#,
            b.people + usize::from(!me.listed)
        ),
        None => "Unranked".into(),
    };
    let score = me.totals.score(b.by);
    let below = if score > 0 {
        let key = parts(&me.totals, b.by)
            .iter()
            .filter(|(_, _, n)| *n > 0)
            .fold(String::new(), |mut out, (class, label, n)| {
                let swatch = match b.by {
                    By::Time => format!("dk-{class}"),
                    By::Tokens => format!("tk {class}"),
                };
                let _ = write!(
                    out,
                    r#"<span><i class="{swatch}"></i>{label} {}</span>"#,
                    amount(b.by, *n)
                );
                out
            });
        format!(
            r#"<span class="ds-split ds-hero__split ds-usplit" role="img" aria-label="{}">{}</span><span class="ds-hero__key">{key}</span>"#,
            esc(&said(&me.totals, b.by)),
            pieces(&me.totals, b.by, score)
        )
    } else {
        String::new()
    };
    let gap = |way: &str, n: &Option<Neighbour>| match n {
        Some(n) => format!(
            r#"<div><dt class="ds-lb-near">{way} #{} {}</dt><dd class="ds-fact">{}</dd></div>"#,
            n.rank,
            esc(&n.name),
            amount(b.by, n.gap)
        ),
        None => format!(
            r#"<div><dt>{way}</dt><dd class="ds-fact">{}</dd></div>"#,
            if score > 0 { "Nobody" } else { "–" }
        ),
    };
    format!(
        r#"
  <section class="ds-hero" aria-labelledby="ds-hero-label">
    <div class="ds-hero__total">
      <span class="ds-hero__label" id="ds-hero-label">{label}</span>
      <span class="ds-lb-spot"><span class="ds-hero__value ds-lb-place">{value}</span>{}</span>
      {below}
    </div>
    <dl class="ds-facts">
      <div><dt>Your time</dt><dd class="ds-fact">{}</dd></div>
      <div title="{} tokens"><dt>Your tokens</dt><dd class="ds-fact">{}</dd></div>
      {}
      {}
    </dl>
  </section>"#,
        hidden(me),
        dur(me.totals.effort() as f64),
        thousands(me.totals.tokens.total()),
        compact(me.totals.tokens.total()),
        gap("Behind", &me.ahead),
        gap("Ahead of", &me.behind),
    )
}

/// For someone others can't see: a crossed-out eye next to their place. Pointing at it says why,
/// and it leads to the switch.
fn hidden(me: &Me) -> String {
    const EYE_OFF: &str = r#"<svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><path d="M10.733 5.076a10.744 10.744 0 0 1 11.205 6.575 1 1 0 0 1 0 .696 10.747 10.747 0 0 1-1.444 2.49"/><path d="M14.084 14.158a3 3 0 0 1-4.242-4.242"/><path d="M17.479 17.499a10.75 10.75 0 0 1-15.417-5.151 1 1 0 0 1 0-.696 10.75 10.75 0 0 1 4.446-5.143"/><path d="m2 2 20 20"/></svg>"#;
    if me.listed {
        return String::new();
    }
    let (icon, tip) = if me.on_leaderboard {
        // A hold: their own numbers, and nothing that says why.
        (
            format!(
                r#"<button type="button" class="ds-lb-off" aria-label="Not listed" aria-describedby="lb-off">{EYE_OFF}</button>"#
            ),
            "Only you can see your place.",
        )
    } else {
        (
            format!(
                r#"<a class="ds-lb-off" href="/settings?tab=privacy" aria-label="Not listed. Open Privacy settings" aria-describedby="lb-off">{EYE_OFF}</a>"#
            ),
            "You’re not on the leaderboard. Only you can see your place.",
        )
    };
    format!(
        r#"<span class="ds-lb-hidden">{icon}<span class="ds-lb-tip" id="lb-off" role="tooltip">{tip}</span></span>"#
    )
}

fn table(b: &Board) -> String {
    if b.rows.is_empty() {
        return format!(
            r#"<section class="ds-card ds-uempty" aria-labelledby="lb-empty"><h2 id="lb-empty" class="ds-card__title ds-card__title--sm">Nobody listed for {}</h2></section>"#,
            over(b.range).replace("last", "the last")
        );
    }
    let url = |page: usize| {
        let c = Choice {
            range: b.range,
            by: b.by,
            page,
        };
        c.url()
    };
    let to = |page: usize| format!("{}#everyone", url(page));
    let mut rows: String = b.rows.iter().map(|e| row(e, b.by, b.top, None)).collect();
    // You're on another page: your row sits past the end that's nearer to it, and leads there.
    if let (Some(rank), Some(page)) = (b.me.rank, b.me.page.filter(|p| *p != b.page)) {
        let mine = Entry {
            rank,
            username: b.me.username.clone(),
            name: b.me.name.clone(),
            avatar_url: b.me.avatar_url.clone(),
            totals: b.me.totals,
            you: true,
        };
        let gap = r#"<li class="ds-lb__gap" aria-hidden="true"></li>"#;
        let mine = row(&mine, b.by, b.top, Some(&format!("{}#you", url(page))));
        if page < b.page {
            rows = format!("{mine}{gap}{rows}");
        } else {
            rows.push_str(&format!("{gap}{mine}"));
        }
    }
    let on = |by: By| if by == b.by { " on" } else { "" };
    format!(
        r#"<section class="ds-card ds-lb-card" id="everyone" aria-label="Everyone">
    <div class="ds-lb-wrap">
      <div class="ds-lb__cols" aria-hidden="true"><span class="num{}">Time</span><span class="num{}">Tokens</span></div>
      <ol class="ds-lb ds-lb--{}">{rows}</ol>
    </div>
    {}
  </section>"#,
        on(By::Time),
        on(By::Tokens),
        b.by.id(),
        pager(b.page, b.pages, to),
    )
}

/// The page numbers worth a link: all of them up to seven, else the first, the last and the
/// ones around `page`, with `None` where some are left out.
fn numbers(page: usize, pages: usize) -> Vec<Option<usize>> {
    if pages <= 7 {
        return (1..=pages).map(Some).collect();
    }
    let from = page.saturating_sub(1).clamp(2, pages - 3);
    let mut out = vec![Some(1)];
    if from > 2 {
        out.push(None);
    }
    out.extend((from..from + 3).map(Some));
    if from + 3 < pages {
        out.push(None);
    }
    out.push(Some(pages));
    out
}

/// Links to the list's other pages; nothing when there's only one.
fn pager(page: usize, pages: usize, to: impl Fn(usize) -> String) -> String {
    if pages < 2 {
        return String::new();
    }
    let arrow = |label: &str, path: &str, n: Option<usize>| {
        let icon = format!(
            r#"<svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><path d="{path}"/></svg>"#
        );
        match n {
            Some(n) => format!(
                r#"<a href="{}" aria-label="{label}">{icon}</a>"#,
                esc(&to(n))
            ),
            None => format!(r#"<span class="off" aria-hidden="true">{icon}</span>"#),
        }
    };
    let links: String = numbers(page, pages)
        .into_iter()
        .map(|n| match n {
            Some(n) => format!(
                r#"<a href="{}" aria-label="Page {n}"{}>{n}</a>"#,
                esc(&to(n)),
                if n == page {
                    r#" aria-current="page""#
                } else {
                    ""
                }
            ),
            None => r#"<span aria-hidden="true">…</span>"#.into(),
        })
        .collect();
    format!(
        r#"<nav class="ds-pager" aria-label="Pages">{}{links}{}</nav>"#,
        arrow(
            "Previous page",
            "m15 18-6-6 6-6",
            (page > 1).then(|| page - 1)
        ),
        arrow(
            "Next page",
            "m9 18 6-6-6-6",
            (page < pages).then(|| page + 1)
        ),
    )
}

/// One person. `to` makes the row a link: your own, on a page that isn't yours.
fn row(e: &Entry, by: By, peak: u64, to: Option<&str>) -> String {
    let score = e.totals.score(by);
    let mut class = String::new();
    if e.rank <= 3 {
        class.push_str(" top");
    }
    if e.you {
        class.push_str(" you");
    }
    let said = esc(&said(&e.totals, by));
    format!(
        r#"<li class="ds-lb__row{class}"{}><span class="ds-lb__rank">{}</span>{}<span class="ds-lb__who"><span class="ds-lb__name"><span>{}</span>{}</span>{}</span><span class="ds-lb__track"><span class="ds-lb__bar" style="width:{:.2}%" role="img" aria-label="{said}" title="{said}">{}</span></span><span class="ds-lb__num time mono"><span class="sr-only">Time </span>{}</span><span class="ds-lb__num tokens mono"><span class="sr-only">Tokens </span>{}</span>{}</li>"#,
        match (e.you, to) {
            (true, None) => r#" id="you" aria-current="true""#,
            (true, Some(_)) => r#" aria-current="true""#,
            (false, _) => "",
        },
        e.rank,
        picture(&e.name, e.avatar_url.as_deref(), "ds-avatar"),
        esc(&e.name),
        if e.you {
            r#"<span class="ds-lb__tag">You</span>"#
        } else {
            ""
        },
        if e.name == e.username {
            String::new()
        } else {
            format!(r#"<span class="ds-lb__user">@{}</span>"#, esc(&e.username))
        },
        (score as f64 / peak.max(1) as f64 * 100.0).min(100.0),
        pieces(&e.totals, by, peak),
        dur(e.totals.effort() as f64),
        compact(e.totals.tokens.total()),
        to.map_or(String::new(), |to| format!(
            r#"<a class="ds-lb__jump" href="{}" aria-label="Go to your place"></a>"#,
            esc(to)
        )),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::{TimeZone, Utc};
    use hindsight_core::pricing::Tokens;

    fn totals(hands_on_s: u64, watching_s: u64) -> Totals {
        Totals {
            hands_on_s,
            watching_s,
            testing_s: 0,
            tokens: Tokens {
                input: 1_000,
                output: 2_000,
                cache_read: 400_000,
                cache_write: 9_000,
            },
        }
    }

    fn entry(rank: usize, name: &str, t: Totals, you: bool) -> Entry {
        Entry {
            rank,
            username: name.to_lowercase().replace(' ', "-"),
            name: name.into(),
            avatar_url: None,
            totals: t,
            you,
        }
    }

    fn board() -> Board {
        Board {
            range: Range::Week,
            by: By::Time,
            start: Utc::now(),
            people: 2,
            top: 10_800,
            page: 1,
            pages: 1,
            rows: vec![
                entry(1, "Ada <3", totals(7200, 3600), false),
                entry(2, "Me", totals(3600, 0), true),
            ],
            me: Me {
                rank: Some(2),
                username: "me".into(),
                name: "Me".into(),
                avatar_url: None,
                totals: totals(3600, 0),
                listed: true,
                on_leaderboard: true,
                page: Some(1),
                ahead: Some(Neighbour {
                    rank: 1,
                    name: "Ada <3".into(),
                    gap: 7200,
                }),
                behind: None,
            },
        }
    }

    fn draw(b: &Board) -> String {
        let now = Tz::UTC.from_utc_datetime(
            &Utc.with_ymd_and_hms(2026, 12, 22, 14, 5, 0)
                .unwrap()
                .naive_utc(),
        );
        page(
            Some(b),
            Choice {
                range: b.range,
                by: b.by,
                page: b.page,
            },
            now,
        )
    }

    #[test]
    fn the_address_keeps_only_what_differs_from_the_default() {
        let c = Choice {
            range: Range::Week,
            by: By::Time,
            page: 1,
        };
        assert_eq!(c.url(), "/leaderboard");
        let c = Choice {
            range: Range::Day,
            by: By::Tokens,
            page: 3,
        };
        assert_eq!(c.url(), "/leaderboard?range=24h&by=tokens&page=3");
    }

    #[test]
    fn your_place_and_everyone_are_drawn_and_names_escaped() {
        let page = draw(&board());
        for part in [
            "Your place by time, last 7 days",
            r#"#2 <span class="of">of 2</span>"#,
            "Behind #1 Ada &lt;3",
            "Nobody",
            "Tue 15 Dec to now",
            r#"class="ds-lb__row top you" id="you" aria-current="true""#,
            "2h 00m hands-on, 1h 00m watching",
            "412K",
        ] {
            assert!(page.contains(part), "missing {part}: {page}");
        }
        assert!(!page.contains("Ada <3"));
        assert!(!page.contains("ds-lb-off"));
    }

    #[test]
    fn someone_not_listed_is_told_so_and_isnt_in_the_rows() {
        let mut b = board();
        b.rows.pop();
        b.people = 1;
        b.me.listed = false;
        b.me.page = None;
        b.me.on_leaderboard = false;
        let page = draw(&b);
        assert!(page.contains("Where you’d be by time"));
        assert!(page.contains(r#"#2 <span class="of">of 2</span>"#));
        assert!(page.contains("You’re not on the leaderboard"));
        assert!(page.contains(r#"class="ds-lb-off" href="/settings?tab=privacy""#));
        assert!(!page.contains("ds-lb__row top you"));
        // Held: the switch is on already, so nothing sends them to it.
        b.me.on_leaderboard = true;
        let page = draw(&b);
        assert!(
            page.contains("Only you can see your place.") && !page.contains("ds-lb-off\" href")
        );
    }

    #[test]
    fn your_row_leads_to_your_page_from_the_others() {
        let mut b = board();
        b.rows.pop();
        b.people = 1000;
        b.pages = 20;
        b.me.rank = Some(140);
        b.me.page = Some(3);
        let jump = r##"class="ds-lb__jump" href="/leaderboard?page=3#you""##;
        let page = draw(&b);
        assert!(page.contains(r#"<span class="ds-lb__rank">140</span>"#));
        assert!(page.contains(jump));
        assert!(page.find("ds-lb__gap") < page.find("ds-lb__jump"));
        // On a later page it comes first.
        b.page = 5;
        let page = draw(&b);
        assert!(page.find("ds-lb__jump") < page.find("ds-lb__gap"));
        assert!(page.contains(
            r##"href="/leaderboard?page=5#everyone" aria-label="Page 5" aria-current="page""##
        ));
        // The switches start over from the first page.
        assert!(page.contains(r#"href="/leaderboard?by=tokens""#));
        assert!(!draw(&board()).contains("ds-pager"));
    }

    #[test]
    fn many_pages_show_the_ends_and_the_ones_around() {
        let said = |page, pages| {
            numbers(page, pages)
                .iter()
                .map(|n| n.map_or("…".into(), |n| n.to_string()))
                .collect::<Vec<_>>()
                .join(" ")
        };
        assert_eq!(said(2, 3), "1 2 3");
        assert_eq!(said(7, 7), "1 2 3 4 5 6 7");
        assert_eq!(said(1, 20), "1 2 3 4 … 20");
        assert_eq!(said(3, 20), "1 2 3 4 … 20");
        assert_eq!(said(9, 20), "1 … 8 9 10 … 20");
        assert_eq!(said(20, 20), "1 … 17 18 19 20");
    }

    #[test]
    fn a_quiet_range_says_so() {
        let mut b = board();
        b.range = Range::Day;
        b.rows.clear();
        b.people = 0;
        b.me.rank = None;
        b.me.totals = Totals::default();
        b.me.ahead = None;
        let page = draw(&b);
        assert!(page.contains("Nobody listed for the last 24 hours"));
        assert!(page.contains("Mon 21 Dec, 14:05 to now"));
        assert!(page.contains("Unranked"));
        assert!(!page.contains("<dd class=\"ds-fact\">Nobody"));
    }
}
