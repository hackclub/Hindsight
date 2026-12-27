//! Adds everyone with a Slack account to the Slack channels in `SLACK_CHANNELS`, as the bot
//! whose token is `SLACK_BOT_TOKEN`: everyone already signed up when the bot is turned on,
//! then each new person when they first sign in.
//!
//! One background task does all of it. It wakes when someone signs in, and once an hour in
//! case a round was cut short, then asks Slack to add everyone it hasn't yet asked about, one
//! person per call, at the pace Slack allows. Whatever Slack answers for a person is recorded
//! in `slack_channel_invites` and they're never asked about again, so someone who leaves a
//! channel stays out of it.
//!
//! The bot needs the scope `channels:write.invites` (and `groups:write.invites` for a private
//! channel), plus `channels:join` so it can join a public channel itself. A private channel
//! needs the bot added to it by hand.

use std::time::Duration;

use anyhow::{Context, Result};
use serde::Deserialize;
use sqlx::PgPool;
use uuid::Uuid;

use crate::state::AppState;

/// Slack's Web API.
pub const SLACK_API: &str = "https://slack.com/api";

/// The wait after every call: `conversations.invite` is Tier 3, about 50 calls a minute.
pub const PACE: Duration = Duration::from_millis(1200);
/// How long the task sleeps between rounds when nobody signs in.
const ROUND_EVERY: Duration = Duration::from_secs(3600);
/// People read from the database at a time.
const PAGE: i64 = 200;

/// The bot, from `SLACK_BOT_TOKEN` and `SLACK_CHANNELS` (see [`crate::config`]).
#[derive(Clone)]
pub struct SlackBot {
    pub token: String,
    /// Channel ids (`C…`, or `G…` for an older private channel), never names.
    pub channels: Vec<String>,
    /// Slack's Web API; something else only in tests.
    pub api: String,
    /// The wait after every call ([`PACE`]; shorter only in tests).
    pub pace: Duration,
}

/// Keeps the token out of logs and error messages.
impl std::fmt::Debug for SlackBot {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SlackBot")
            .field("token", &"xoxb-…")
            .field("channels", &self.channels)
            .field("api", &self.api)
            .field("pace", &self.pace)
            .finish()
    }
}

/// Channel ids from `SLACK_CHANNELS`: comma-separated, each like `C0123ABCDEF`. A `#name`
/// is refused, since Slack takes only ids here.
pub fn parse_channels(v: &str) -> Result<Vec<String>> {
    let mut out: Vec<String> = Vec::new();
    for id in v.split(',').map(str::trim).filter(|id| !id.is_empty()) {
        let valid = (9..=12).contains(&id.len())
            && (id.starts_with('C') || id.starts_with('G'))
            && id
                .bytes()
                .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit());
        anyhow::ensure!(
            valid,
            "SLACK_CHANNELS takes channel ids like C0123ABCDEF, not names ({id:?}): the id is \
             at the bottom of the channel's details in Slack"
        );
        if !out.iter().any(|c| c == id) {
            out.push(id.to_string());
        }
    }
    anyhow::ensure!(!out.is_empty(), "SLACK_CHANNELS has no channel ids in it");
    Ok(out)
}

/// The bot from its two settings: both, or neither (no bot).
pub fn bot_from(token: Option<String>, channels: Option<String>) -> Result<Option<SlackBot>> {
    match (token, channels) {
        (None, None) => Ok(None),
        (Some(_), None) => anyhow::bail!(
            "SLACK_BOT_TOKEN is set without SLACK_CHANNELS: list the channel ids to add people to"
        ),
        (None, Some(_)) => anyhow::bail!(
            "SLACK_CHANNELS is set without SLACK_BOT_TOKEN, the bot that adds people to them"
        ),
        (Some(token), Some(channels)) => {
            anyhow::ensure!(
                token.starts_with("xoxb-"),
                "SLACK_BOT_TOKEN must be the app's bot token (xoxb-...), from OAuth & Permissions"
            );
            Ok(Some(SlackBot {
                token,
                channels: parse_channels(&channels)?,
                api: SLACK_API.to_string(),
                pace: PACE,
            }))
        }
    }
}

/// Starts the task, when a bot is configured. Signing in wakes it through
/// [`AppState::slack_invites`].
pub fn spawn(state: &AppState) {
    let Some(bot) = state.cfg.slack_bot.clone() else {
        return;
    };
    let (pool, http, wake) = (
        state.pool.clone(),
        state.http.clone(),
        state.slack_invites.clone(),
    );
    tracing::info!(
        channels = bot.channels.len(),
        "adding people to Slack channels"
    );
    tokio::spawn(async move {
        loop {
            match round(&pool, &http, &bot).await {
                Ok(0) => {}
                Ok(n) => tracing::info!(people = n, "Slack channel invites sent"),
                Err(e) => {
                    tracing::warn!(error = ?e, "Slack channel invites stopped; trying again later")
                }
            }
            tokio::select! {
                () = wake.notified() => {}
                () = tokio::time::sleep(ROUND_EVERY) => {}
            }
        }
    });
}

/// What Slack said to one call.
#[derive(Debug, PartialEq, Eq)]
enum Reply {
    Ok,
    Refused(String),
    /// HTTP 429: wait this long, then try again.
    RateLimited(Duration),
}

/// What to do about one person after asking Slack to add them.
#[derive(Debug, PartialEq, Eq)]
enum Next {
    /// Done with them: write down what Slack said and don't ask again.
    Record(String),
    /// Ask about them again after this long.
    Wait(Duration),
    /// The bot isn't in the channel, so it can't add anyone yet.
    NotInChannel,
    /// Nobody can be added to this channel now (archived, missing, a token or scope problem).
    /// Leave it until the next round.
    SkipChannel(String),
    /// An answer this doesn't know. It may be about this person only, so go on with the next
    /// one, unless it keeps coming ([`UNKNOWN_IN_A_ROW`]).
    SkipPerson(String),
    /// Slack is having trouble: stop the round.
    StopRound(String),
}

/// Answers about one person: they're done, whatever happens next round.
const DONE_FOR_PERSON: &[&str] = &[
    "already_in_channel",
    "cant_invite_self",
    "cant_invite",
    "user_not_found",
    "user_is_restricted",
    "user_is_ultra_restricted",
    "ura_max_channels",
    "user_disabled",
];

/// Answers about the channel or the bot: the same for everyone.
const CHANNEL_TROUBLE: &[&str] = &[
    "channel_not_found",
    "is_archived",
    "method_not_supported_for_channel_type",
    "missing_scope",
    "not_authed",
    "invalid_auth",
    "account_inactive",
    "token_revoked",
    "token_expired",
    "not_allowed_token_type",
    "access_denied",
    "restricted_action",
];

/// This many unknown answers in a row are about the channel after all.
const UNKNOWN_IN_A_ROW: usize = 5;

/// Answers that mean Slack itself is having trouble.
const SLACK_TROUBLE: &[&str] = &[
    "internal_error",
    "fatal_error",
    "service_unavailable",
    "request_timeout",
];

fn next(reply: Reply) -> Next {
    match reply {
        Reply::Ok => Next::Record("invited".into()),
        Reply::RateLimited(wait) => Next::Wait(wait),
        Reply::Refused(e) if e == "ratelimited" => Next::Wait(Duration::from_secs(30)),
        Reply::Refused(e) if e == "not_in_channel" => Next::NotInChannel,
        Reply::Refused(e) if DONE_FOR_PERSON.contains(&e.as_str()) => Next::Record(e),
        Reply::Refused(e) if SLACK_TROUBLE.contains(&e.as_str()) => Next::StopRound(e),
        // About the channel or the bot, not the person, so nobody is marked done because of
        // it; it's logged, and tried again next round.
        Reply::Refused(e) if CHANNEL_TROUBLE.contains(&e.as_str()) => Next::SkipChannel(e),
        // Neither is anyone here: they're asked about again next round.
        Reply::Refused(e) => Next::SkipPerson(e),
    }
}

#[derive(Deserialize)]
struct SlackBody {
    ok: bool,
    error: Option<String>,
}

/// One Web API call, followed by the wait that keeps the bot inside Slack's rate limit.
async fn call(
    http: &reqwest::Client,
    bot: &SlackBot,
    method: &str,
    form: &[(&str, &str)],
) -> Result<Reply> {
    let sent = http
        .post(format!("{}/{method}", bot.api))
        .bearer_auth(&bot.token)
        .form(form)
        .timeout(Duration::from_secs(10))
        .send()
        .await;
    let reply = async {
        let resp = sent.map_err(reqwest::Error::without_url)?;
        if resp.status() == reqwest::StatusCode::TOO_MANY_REQUESTS {
            let secs = resp
                .headers()
                .get(reqwest::header::RETRY_AFTER)
                .and_then(|v| v.to_str().ok())
                .and_then(|v| v.trim().parse::<u64>().ok())
                .unwrap_or(30);
            return Ok(Reply::RateLimited(Duration::from_secs(secs.clamp(1, 600))));
        }
        let body: SlackBody = resp
            .error_for_status()
            .map_err(reqwest::Error::without_url)?
            .json()
            .await
            .map_err(reqwest::Error::without_url)?;
        Ok::<_, reqwest::Error>(if body.ok {
            Reply::Ok
        } else {
            Reply::Refused(body.error.unwrap_or_else(|| "unknown_error".into()))
        })
    }
    .await
    .with_context(|| format!("Slack's {method} couldn't be reached"));
    tokio::time::sleep(bot.pace).await;
    reply
}

/// One pass over every channel: asks Slack to add everyone not yet asked about. Returns how
/// many people were added.
pub async fn round(pool: &PgPool, http: &reqwest::Client, bot: &SlackBot) -> Result<usize> {
    let mut added = 0;
    for channel in &bot.channels {
        added += fill_channel(pool, http, bot, channel).await?;
    }
    Ok(added)
}

/// People with a Slack account not yet asked about for `channel` (with their current Slack
/// id), oldest accounts first, without the ones in `skipped`.
pub async fn pending(
    pool: &PgPool,
    channel: &str,
    limit: i64,
    skipped: &[Uuid],
) -> Result<Vec<(Uuid, String)>> {
    Ok(sqlx::query_as(
        "SELECT u.id, u.slack_id FROM users u
         WHERE u.slack_id ~ '^[A-Z0-9]{9,12}$'
           AND NOT EXISTS (SELECT 1 FROM slack_channel_invites i
                           WHERE i.user_id = u.id AND i.channel_id = $1
                             AND i.slack_id = u.slack_id)
           AND u.id <> ALL($3)
         ORDER BY u.created_at, u.id
         LIMIT $2",
    )
    .bind(channel)
    .bind(limit)
    .bind(skipped)
    .fetch_all(pool)
    .await?)
}

async fn fill_channel(
    pool: &PgPool,
    http: &reqwest::Client,
    bot: &SlackBot,
    channel: &str,
) -> Result<usize> {
    let mut added = 0;
    let mut tried_join = false;
    // People passed over this round, and how many of them were the last ones asked about.
    let mut skipped: Vec<Uuid> = Vec::new();
    let mut in_a_row = 0;
    loop {
        let people = pending(pool, channel, PAGE, &skipped).await?;
        if people.is_empty() {
            return Ok(added);
        }
        'people: for (user_id, slack_id) in people {
            let outcome = loop {
                let reply = call(
                    http,
                    bot,
                    "conversations.invite",
                    &[("channel", channel), ("users", &slack_id)],
                )
                .await?;
                match next(reply) {
                    Next::Record(outcome) => break outcome,
                    Next::Wait(wait) => {
                        tracing::debug!(?wait, "Slack asked the channel bot to slow down");
                        tokio::time::sleep(wait).await;
                    }
                    Next::NotInChannel if !tried_join => {
                        tried_join = true;
                        // A public channel the bot can join itself; a private one it can't.
                        match call(http, bot, "conversations.join", &[("channel", channel)]).await?
                        {
                            Reply::Ok => tracing::info!(channel, "joined Slack channel"),
                            other => {
                                tracing::warn!(
                                    channel,
                                    reply = ?other,
                                    "the bot isn't in this Slack channel and couldn't join it: \
                                     add it to the channel in Slack"
                                );
                                return Ok(added);
                            }
                        }
                    }
                    Next::NotInChannel => {
                        tracing::warn!(channel, "the bot isn't in this Slack channel");
                        return Ok(added);
                    }
                    Next::SkipChannel(e) => {
                        tracing::warn!(
                            channel,
                            error = %e,
                            "Slack won't let the bot add people to this channel; trying again \
                             next round"
                        );
                        return Ok(added);
                    }
                    Next::SkipPerson(e) => {
                        tracing::warn!(
                            channel,
                            %user_id,
                            error = %e,
                            "Slack won't let the bot add this person; trying again next round"
                        );
                        skipped.push(user_id);
                        in_a_row += 1;
                        if in_a_row >= UNKNOWN_IN_A_ROW {
                            return Ok(added);
                        }
                        continue 'people;
                    }
                    Next::StopRound(e) => anyhow::bail!("Slack said {e}"),
                }
            };
            in_a_row = 0;
            sqlx::query(
                "INSERT INTO slack_channel_invites (user_id, channel_id, slack_id, outcome)
                 VALUES ($1, $2, $3, $4)
                 ON CONFLICT (user_id, channel_id) DO UPDATE
                 SET slack_id = EXCLUDED.slack_id, outcome = EXCLUDED.outcome,
                     invited_at = now()",
            )
            .bind(user_id)
            .bind(channel)
            .bind(&slack_id)
            .bind(&outcome)
            .execute(pool)
            .await?;
            if outcome == "invited" {
                added += 1;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn channels_are_ids_not_names() {
        assert_eq!(
            parse_channels(" C0123ABCDEF, G0123ABCDE ,C0123ABCDEF,").unwrap(),
            vec!["C0123ABCDEF", "G0123ABCDE"],
            "trimmed, deduplicated"
        );
        assert!(parse_channels("#hindsight").is_err());
        assert!(parse_channels("hindsight").is_err());
        assert!(parse_channels("c0123abcdef").is_err());
        assert!(
            parse_channels("U0123ABCDEF").is_err(),
            "a person, not a channel"
        );
        assert!(parse_channels(" , ").is_err());
    }

    #[test]
    fn the_bot_needs_both_settings_or_neither() {
        let s = |v: &str| Some(v.to_string());
        assert!(bot_from(None, None).unwrap().is_none());
        assert!(bot_from(s("xoxb-1"), None).is_err());
        assert!(bot_from(None, s("C0123ABCDEF")).is_err());
        assert!(
            bot_from(s("xapp-1"), s("C0123ABCDEF")).is_err(),
            "a bot token"
        );
        let bot = bot_from(s("xoxb-secret"), s("C0123ABCDEF"))
            .unwrap()
            .unwrap();
        assert_eq!(bot.channels, vec!["C0123ABCDEF"]);
        assert!(
            !format!("{bot:?}").contains("secret"),
            "the token stays out of logs"
        );
    }

    #[test]
    fn what_slack_says_decides_what_happens_to_the_person() {
        let refused = |e: &str| next(Reply::Refused(e.into()));
        assert_eq!(next(Reply::Ok), Next::Record("invited".into()));
        assert_eq!(
            refused("already_in_channel"),
            Next::Record("already_in_channel".into())
        );
        assert_eq!(
            refused("user_is_restricted"),
            Next::Record("user_is_restricted".into()),
            "a guest can't be added: done, not retried forever"
        );
        assert_eq!(refused("not_in_channel"), Next::NotInChannel);
        assert_eq!(
            next(Reply::RateLimited(Duration::from_secs(7))),
            Next::Wait(Duration::from_secs(7))
        );
        assert_eq!(refused("ratelimited"), Next::Wait(Duration::from_secs(30)));
        assert_eq!(
            refused("is_archived"),
            Next::SkipChannel("is_archived".into())
        );
        assert_eq!(
            refused("missing_scope"),
            Next::SkipChannel("missing_scope".into()),
            "a bot problem never marks the person done"
        );
        assert_eq!(
            refused("something_new"),
            Next::SkipPerson("something_new".into()),
            "one person's unknown answer doesn't hold up the rest"
        );
        assert_eq!(
            refused("internal_error"),
            Next::StopRound("internal_error".into())
        );
    }
}
