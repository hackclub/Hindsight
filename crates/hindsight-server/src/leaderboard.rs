//! `GET /api/v1/leaderboard`: everyone who is on it, ranked by the time that counted (Effort:
//! Hands-on, Watching and Testing) or by the tokens their agents used, over the last 24 hours or 7 days.
//! The website's Leaderboard tab and the desktop app's draw it.
//!
//! Only accounts with `users.on_leaderboard` (apart from Public stats) are listed, and
//! never a held one. Whoever is asking also gets their own place, listed or not: where they are, or where they'd be.
//!
//! Ranges run back from now rather than from midnight, so they're the same stretch of time for
//! everyone, whatever their time zone. Time is the server's own count
//! ([`crate::credit`]), tokens are what finished agent runs reported, each run once however many
//! computers sent it, as on Usage.
//!
//! Adding up everyone is kept for a little while per range ([`Range::keep`]). Who is listed, and
//! under what name, is read on every request: switching it off, or a hold, takes
//! someone off at once.

use std::cmp::Reverse;
use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration as StdDuration, Instant};

use axum::extract::{Query, State};
use axum::Json;
use chrono::{DateTime, Duration, Utc};
use hindsight_core::pricing::Tokens;
use serde::{Deserialize, Serialize};
use sqlx::PgPool;
use tokio::sync::Mutex;
use uuid::Uuid;

use crate::auth::UserAuth;
use crate::credit::CLOCK_TOLERANCE;
use crate::error::{AppError, AppResult};
use crate::state::AppState;

/// People on one page of the list.
pub const PAGE_ROWS: usize = 50;
/// Less counted time than this reads as "0m", so it ranks nobody.
const MIN_TIME_S: u64 = 60;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub enum Range {
    #[serde(rename = "24h")]
    Day,
    #[serde(rename = "7d")]
    Week,
}

impl Range {
    pub const ALL: [Range; 2] = [Range::Day, Range::Week];

    pub fn parse(s: &str) -> Option<Range> {
        Range::ALL.into_iter().find(|r| r.id() == s)
    }

    pub fn id(self) -> &'static str {
        match self {
            Range::Day => "24h",
            Range::Week => "7d",
        }
    }

    /// Where the range starts.
    pub fn start(self, now: DateTime<Utc>) -> DateTime<Utc> {
        match self {
            Range::Day => now - Duration::hours(24),
            Range::Week => now - Duration::days(7),
        }
    }

    /// How long everyone's totals are kept: the longer the range, the more there is to add up
    /// and the less a few minutes change it.
    fn keep(self) -> StdDuration {
        StdDuration::from_secs(match self {
            Range::Day => 60,
            Range::Week => 2 * 60,
        })
    }
}

/// What people are ranked by.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum By {
    Time,
    Tokens,
}

impl By {
    pub const ALL: [By; 2] = [By::Time, By::Tokens];

    pub fn parse(s: &str) -> Option<By> {
        By::ALL.into_iter().find(|b| b.id() == s)
    }

    pub fn id(self) -> &'static str {
        match self {
            By::Time => "time",
            By::Tokens => "tokens",
        }
    }
}

/// One person's range.
#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize)]
pub struct Totals {
    pub hands_on_s: u64,
    pub watching_s: u64,
    pub testing_s: u64,
    pub tokens: Tokens,
}

impl Totals {
    pub fn effort(&self) -> u64 {
        self.hands_on_s + self.watching_s + self.testing_s
    }

    /// What ranks them; 0 is no place.
    pub fn score(&self, by: By) -> u64 {
        match by {
            By::Time if self.effort() < MIN_TIME_S => 0,
            By::Time => self.effort(),
            By::Tokens => self.tokens.total(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Entry {
    /// People level with each other share a place, and the next one skips past them: 1, 1, 3.
    pub rank: usize,
    pub username: String,
    /// The display name, else the username.
    pub name: String,
    pub avatar_url: Option<String>,
    #[serde(flatten)]
    pub totals: Totals,
    /// The person asking.
    pub you: bool,
}

/// The person one place up or down, and how far away they are (seconds or tokens).
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Neighbour {
    pub rank: usize,
    pub name: String,
    pub gap: u64,
}

/// The person asking.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Me {
    /// Their place, or the one they'd have if they were listed; `None` with nothing to rank.
    pub rank: Option<usize>,
    pub username: String,
    pub name: String,
    pub avatar_url: Option<String>,
    #[serde(flatten)]
    pub totals: Totals,
    /// Others see them on the board.
    pub listed: bool,
    /// Their Leaderboard switch. On without being `listed`, their account is held.
    pub on_leaderboard: bool,
    /// The page of the list they're on; `None` when they aren't in it.
    pub page: Option<usize>,
    pub ahead: Option<Neighbour>,
    pub behind: Option<Neighbour>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Board {
    pub range: Range,
    pub by: By,
    /// Where the range starts.
    pub start: DateTime<Utc>,
    /// How many people have a place, whether or not `rows` reaches them.
    pub people: usize,
    /// The first place's seconds or tokens: what every page's bars are drawn against.
    pub top: u64,
    /// Which page `rows` is, from 1, and how many there are.
    pub page: usize,
    pub pages: usize,
    /// This page's [`PAGE_ROWS`].
    pub rows: Vec<Entry>,
    pub me: Me,
}

type Everyone = Arc<HashMap<Uuid, Totals>>;

/// Everyone's totals per range, in [`Range::ALL`]'s order. Whoever finds one stale adds it up
/// while the rest wait for them, so a busy minute asks the database once.
#[derive(Default)]
pub struct Cache([Mutex<Option<(Instant, Everyone)>>; 2]);

impl Cache {
    async fn get(&self, pool: &PgPool, range: Range, now: DateTime<Utc>) -> AppResult<Everyone> {
        let mut slot = self.0[range as usize].lock().await;
        if let Some((at, all)) = slot.as_ref() {
            if at.elapsed() < range.keep() {
                return Ok(all.clone());
            }
        }
        let all = Arc::new(everyone(pool, range, now).await?);
        *slot = Some((Instant::now(), all.clone()));
        Ok(all)
    }
}

/// Everyone's time and tokens over `range`, whether they share them or not.
async fn everyone(
    pool: &PgPool,
    range: Range,
    now: DateTime<Utc>,
) -> AppResult<HashMap<Uuid, Totals>> {
    let start = range.start(now);
    let time = sqlx::query_as::<_, (Uuid, i64, i64, i64)>(
        "SELECT user_id, sum(hands_on_s)::bigint, sum(watching_s)::bigint,
                sum(testing_s)::bigint
         FROM credited_minutes WHERE minute >= $1 AND minute < $2
         GROUP BY user_id",
    )
    .bind(start)
    .bind(now)
    .fetch_all(pool);
    // As in rollups: a run two computers sent counts once, and one that reached the server
    // before it happened doesn't count.
    let tokens = sqlx::query_as::<_, (Uuid, i64, i64, i64, i64)>(
        "SELECT user_id, sum(input)::bigint, sum(output)::bigint,
                sum(cache_read)::bigint, sum(cache_write)::bigint
         FROM (
             SELECT DISTINCT ON (e.user_id, e.id) e.user_id,
                    COALESCE((e.body->'meta'->>'input_tokens')::bigint, 0) AS input,
                    COALESCE((e.body->'meta'->>'output_tokens')::bigint, 0) AS output,
                    COALESCE((e.body->'meta'->>'cache_read_tokens')::bigint, 0) AS cache_read,
                    COALESCE((e.body->'meta'->>'cache_write_tokens')::bigint, 0) AS cache_write
             FROM events e
             JOIN chain_batches b ON b.device_id = e.device_id AND b.seq = e.batch_seq
             WHERE e.body->>'kind' = 'agent_run_finished' AND e.ts >= $1 AND e.ts < $2
               AND e.ts <= b.received_at + make_interval(secs => $3)
             ORDER BY e.user_id, e.id, e.device_id
         ) runs
         GROUP BY user_id",
    )
    .bind(start)
    .bind(now)
    .bind(CLOCK_TOLERANCE.num_seconds() as f64)
    .fetch_all(pool);
    let (time, tokens) = tokio::try_join!(time, tokens)?;

    let n = |v: i64| u64::try_from(v).unwrap_or(0);
    let mut all: HashMap<Uuid, Totals> = HashMap::new();
    for (user, hands_on, watching, testing) in time {
        let t = all.entry(user).or_default();
        t.hands_on_s = n(hands_on);
        t.watching_s = n(watching);
        t.testing_s = n(testing);
    }
    for (user, input, output, cache_read, cache_write) in tokens {
        all.entry(user).or_default().tokens = Tokens {
            input: n(input),
            output: n(output),
            cache_read: n(cache_read),
            cache_write: n(cache_write),
        };
    }
    Ok(all)
}

/// Someone who may be on the board, or the person asking.
#[derive(Debug, Clone, sqlx::FromRow)]
struct Person {
    id: Uuid,
    username: String,
    display_name: Option<String>,
    avatar_url: Option<String>,
    on_leaderboard: bool,
    listed: bool,
}

impl Person {
    fn name(&self) -> String {
        self.display_name
            .as_deref()
            .map(str::trim)
            .filter(|n| !n.is_empty())
            .unwrap_or(&self.username)
            .to_string()
    }
}

/// Ranks `people` for `viewer`, who is one of them.
fn rank(
    people: Vec<Person>,
    all: &HashMap<Uuid, Totals>,
    viewer: Uuid,
    range: Range,
    by: By,
    page: usize,
    now: DateTime<Utc>,
) -> Option<Board> {
    let totals = |p: &Person| all.get(&p.id).copied().unwrap_or_default();
    let mine = people.iter().find(|p| p.id == viewer)?.clone();
    let mut placed: Vec<(Person, Totals, u64)> = people
        .into_iter()
        .filter(|p| p.listed)
        .map(|p| {
            let t = totals(&p);
            let score = t.score(by);
            (p, t, score)
        })
        .filter(|(_, _, score)| *score > 0)
        .collect();
    // Level: by name, so the order doesn't change between two looks.
    placed.sort_by(|a, b| (Reverse(a.2), &a.0.username).cmp(&(Reverse(b.2), &b.0.username)));
    // One more than the people strictly ahead.
    let rank_of = |score: u64| placed.partition_point(|(_, _, s)| *s > score) + 1;

    let my_totals = totals(&mine);
    let my_score = my_totals.score(by);
    let near = |(p, _, score): &(Person, Totals, u64)| Neighbour {
        // Someone not listed pushes the people below them down one, as if they were.
        rank: rank_of(*score) + usize::from(!mine.listed && *score < my_score),
        name: p.name(),
        gap: score.abs_diff(my_score),
    };
    let (ahead, behind) = if my_score > 0 {
        (
            placed.iter().rfind(|(_, _, s)| *s > my_score).map(near),
            placed.iter().find(|(_, _, s)| *s < my_score).map(near),
        )
    } else {
        (None, None)
    };
    // A page past the end (people left since the link was made) is the last one.
    let pages = placed.len().div_ceil(PAGE_ROWS).max(1);
    let page = page.clamp(1, pages);
    let my_page = placed
        .iter()
        .position(|(p, _, _)| p.id == viewer)
        .map(|i| i / PAGE_ROWS + 1);
    Some(Board {
        range,
        by,
        start: range.start(now),
        people: placed.len(),
        top: placed.first().map_or(0, |(_, _, score)| *score),
        page,
        pages,
        rows: placed
            .iter()
            .skip((page - 1) * PAGE_ROWS)
            .take(PAGE_ROWS)
            .map(|(p, t, score)| Entry {
                rank: rank_of(*score),
                username: p.username.clone(),
                name: p.name(),
                avatar_url: p.avatar_url.clone(),
                totals: *t,
                you: p.id == viewer,
            })
            .collect(),
        me: Me {
            rank: (my_score > 0).then(|| rank_of(my_score)),
            username: mine.username.clone(),
            name: mine.name(),
            avatar_url: mine.avatar_url.clone(),
            totals: my_totals,
            listed: mine.listed,
            on_leaderboard: mine.on_leaderboard,
            page: my_page,
            ahead,
            behind,
        },
    })
}

/// Page `page` (from 1) of the board as `viewer` sees it.
pub async fn load(
    s: &AppState,
    viewer: Uuid,
    range: Range,
    by: By,
    page: usize,
) -> AppResult<Board> {
    let now = Utc::now();
    let all = s.leaderboard.get(&s.pool, range, now).await?;
    let people: Vec<Person> = sqlx::query_as(
        "SELECT id, username, display_name, avatar_url, on_leaderboard,
                on_leaderboard AND held_at IS NULL AS listed
         FROM users WHERE (on_leaderboard AND held_at IS NULL) OR id = $1",
    )
    .bind(viewer)
    .fetch_all(&s.pool)
    .await?;
    rank(people, &all, viewer, range, by, page, now)
        .ok_or_else(|| AppError::unauthorized("sign in first"))
}

#[derive(Debug, Deserialize)]
pub struct BoardQuery {
    /// `24h` or `7d` (the default).
    range: Option<String>,
    /// `time` (the default) or `tokens`.
    by: Option<String>,
    /// From 1, the default.
    page: Option<usize>,
}

pub async fn get(
    State(s): State<AppState>,
    auth: UserAuth,
    Query(q): Query<BoardQuery>,
) -> AppResult<Json<Board>> {
    let range = Range::parse(q.range.as_deref().unwrap_or("7d"))
        .ok_or_else(|| AppError::bad_request("range must be 24h or 7d"))?;
    let by = By::parse(q.by.as_deref().unwrap_or("time"))
        .ok_or_else(|| AppError::bad_request("by must be time or tokens"))?;
    Ok(Json(
        load(&s, auth.user_id, range, by, q.page.unwrap_or(1)).await?,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn person(n: u128, name: &str, listed: bool) -> Person {
        Person {
            id: Uuid::from_u128(n),
            username: name.into(),
            display_name: None,
            avatar_url: None,
            on_leaderboard: listed,
            listed,
        }
    }

    fn time(hands_on_s: u64, watching_s: u64) -> Totals {
        Totals {
            hands_on_s,
            watching_s,
            testing_s: 0,
            tokens: Tokens::default(),
        }
    }

    fn board(people: Vec<Person>, all: &[(u128, Totals)], viewer: u128, by: By) -> Board {
        board_page(people, all, viewer, by, 1)
    }

    fn board_page(
        people: Vec<Person>,
        all: &[(u128, Totals)],
        viewer: u128,
        by: By,
        page: usize,
    ) -> Board {
        let all = all.iter().map(|(n, t)| (Uuid::from_u128(*n), *t)).collect();
        rank(
            people,
            &all,
            Uuid::from_u128(viewer),
            Range::Week,
            by,
            page,
            Utc::now(),
        )
        .unwrap()
    }

    #[test]
    fn level_people_share_a_place_and_the_next_skips_past_them() {
        let b = board(
            vec![
                person(1, "zoe", true),
                person(2, "ada", true),
                person(3, "kim", true),
                person(4, "idle", true),
                person(5, "blink", true),
            ],
            &[
                (1, time(3600, 0)),
                (2, time(0, 3600)),
                (
                    3,
                    Totals {
                        testing_s: 200,
                        ..time(300, 100)
                    },
                ),
                (5, time(59, 0)),
            ],
            3,
            By::Time,
        );
        let places: Vec<_> = b
            .rows
            .iter()
            .map(|r| (r.rank, r.username.as_str()))
            .collect();
        assert_eq!(places, [(1, "ada"), (1, "zoe"), (3, "kim")]);
        assert_eq!(b.people, 3, "under a minute is no place");
        assert_eq!(b.me.rank, Some(3));
        assert_eq!(
            b.me.ahead.as_ref().map(|n| (n.rank, n.gap)),
            Some((1, 3000))
        );
        assert_eq!(b.me.behind, None);
        assert!(b.rows[2].you && !b.rows[0].you);
    }

    #[test]
    fn someone_not_listed_sees_where_they_would_be_and_nobody_sees_them() {
        let people = || {
            vec![
                person(1, "ada", true),
                person(2, "me", false),
                person(3, "kim", true),
            ]
        };
        let all = [(1, time(3000, 0)), (2, time(2000, 0)), (3, time(1000, 0))];
        let b = board(people(), &all, 2, By::Time);
        assert_eq!((b.people, b.rows.len()), (2, 2));
        assert!(b.rows.iter().all(|r| r.username != "me"));
        assert_eq!((b.me.rank, b.me.listed), (Some(2), false));
        assert_eq!(b.me.ahead.unwrap().name, "ada");
        let behind = b.me.behind.unwrap();
        assert_eq!((behind.name.as_str(), behind.rank), ("kim", 3));
    }

    #[test]
    fn tokens_rank_by_every_kind_and_no_tokens_is_no_place() {
        let tokens = |input, cache_read| Totals {
            tokens: Tokens {
                input,
                cache_read,
                ..Tokens::default()
            },
            ..time(7200, 0)
        };
        let b = board(
            vec![
                person(1, "ada", true),
                person(2, "kim", true),
                person(3, "me", true),
            ],
            &[
                (1, tokens(500, 0)),
                (2, tokens(10, 900)),
                (3, time(9000, 0)),
            ],
            3,
            By::Tokens,
        );
        assert_eq!(b.rows[0].username, "kim");
        assert_eq!(b.me.rank, None);
        assert_eq!((b.me.ahead, b.me.behind), (None, None));
    }

    #[test]
    fn every_place_is_on_a_page_and_bars_share_one_scale() {
        let people = || {
            (1..=120)
                .map(|n| person(n, &format!("p{n:03}"), true))
                .collect()
        };
        let all: Vec<_> = (1..=120u128)
            .map(|n| (n, time(60 * (200 - n as u64), 0)))
            .collect();
        let page = |n| board_page(people(), &all, 115, By::Time, n);
        let ends = |b: &Board| (b.rows[0].rank, b.rows.last().unwrap().rank);
        let (first, last) = (page(1), page(3));
        assert_eq!((first.people, first.pages), (120, 3));
        assert_eq!((ends(&first), ends(&page(2))), ((1, 50), (51, 100)));
        assert_eq!(ends(&last), (101, 120));
        assert_eq!((first.top, last.top), (60 * 199, 60 * 199));
        // Whoever is asking knows which page is theirs from any of them.
        assert_eq!((first.me.rank, first.me.page), (Some(115), Some(3)));
        assert!(first.rows.iter().all(|r| !r.you));
        assert!(last.rows.iter().any(|r| r.you));
        // Out of range is the nearest page there is.
        assert_eq!((page(0).page, page(99).page), (1, 3));
    }

    #[test]
    fn ranges_and_metrics_read_back_from_their_ids() {
        for r in Range::ALL {
            assert_eq!(Range::parse(r.id()), Some(r));
            assert_eq!(serde_json::to_value(r).unwrap(), r.id());
        }
        for b in By::ALL {
            assert_eq!(By::parse(b.id()), Some(b));
            assert_eq!(serde_json::to_value(b).unwrap(), b.id());
        }
        assert_eq!(Range::parse("30d"), None);
    }
}
