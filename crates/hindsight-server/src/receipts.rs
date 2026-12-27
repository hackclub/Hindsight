//! Upload receipts (see [`hindsight_core::receipt`]): handing them out, and holding a
//! device to the ones it has sealed into its chain.
//!
//! - **Issuing**: an upload that stored new events (other than receipts) gets a receipt, at
//!   most one per [`RECEIPT_EVERY_SECS`], dated with the server's clock.
//! - **Holding to them**: an event sealed after a receipt the server issued to this device,
//!   but dated more than [`RECEIPT_SLACK_SECS`] before it, was made up after the fact. It
//!   is set aside (`before_receipt`) and earns nothing. A receipt that doesn't check out
//!   (made up, or another person's) is set aside too (`receipt_invalid`) and holds nothing.
//!   One issued to another of the same person's devices is genuine: signing in again makes a
//!   computer a new device, which uploads its whole history, old receipts included. It is
//!   kept, and holds nothing either.
//! - **Missing ones**: a client that leaves its receipts out of its chain escapes the rule
//!   above, so the server counts, per device, the uploads in a row that carried events made
//!   after it handed out a receipt but not that receipt (`devices.receipts_missed`). A
//!   genuine client misses one only when a response got lost; the count is for reviewers,
//!   and changes no one's time by itself.

use chrono::{DateTime, Duration, Utc};
use hindsight_core::event::{Event, EventKind};
use hindsight_core::receipt::{self, RECEIPT_SLACK_SECS};
use sqlx::PgConnection;
use uuid::Uuid;

use crate::auth::DeviceAuth;
use crate::credit::CLOCK_TOLERANCE;

/// A receipt is handed out at most this often. Room enough for backdating stays small
/// (this plus [`RECEIPT_SLACK_SECS`]), and a device that uploads every minute doesn't add a
/// receipt event every minute.
pub const RECEIPT_EVERY_SECS: i64 = 5 * 60;

/// A device's receipts as the server knows them.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct DeviceReceipts {
    /// When the newest receipt handed to the device was issued.
    pub issued_at: Option<DateTime<Utc>>,
    /// When the newest valid receipt in the device's chain was issued.
    pub chained_at: Option<DateTime<Utc>>,
    /// Uploads in a row that left out a receipt they should have carried.
    pub missed: i32,
}

/// Read a device's receipts, locking its row: one upload per device at a time, so two
/// retries can't both append the same batch.
pub async fn lock(conn: &mut PgConnection, device: Uuid) -> sqlx::Result<DeviceReceipts> {
    let (issued_at, chained_at, missed): (Option<DateTime<Utc>>, Option<DateTime<Utc>>, i32) =
        sqlx::query_as(
            "SELECT receipt_issued_at, receipt_chained_at, receipts_missed
             FROM devices WHERE id = $1 FOR UPDATE",
        )
        .bind(device)
        .fetch_one(conn)
        .await?;
    Ok(DeviceReceipts {
        issued_at,
        chained_at,
        missed,
    })
}

/// The other devices `auth`'s user ever signed in, whose receipts their history may hold.
pub async fn other_devices(conn: &mut PgConnection, auth: &DeviceAuth) -> sqlx::Result<Vec<Uuid>> {
    sqlx::query_scalar("SELECT id FROM devices WHERE user_id = $1 AND id <> $2")
        .bind(auth.user_id)
        .bind(auth.device_id)
        .fetch_all(conn)
        .await
}

pub async fn save(conn: &mut PgConnection, device: Uuid, r: &DeviceReceipts) -> sqlx::Result<()> {
    sqlx::query(
        "UPDATE devices SET receipt_issued_at = $2, receipt_chained_at = $3, receipts_missed = $4
         WHERE id = $1",
    )
    .bind(device)
    .bind(r.issued_at)
    .bind(r.chained_at)
    .bind(r.missed)
    .execute(conn)
    .await?;
    Ok(())
}

/// Goes through one upload's new events in chain order, holding each to the newest receipt
/// sealed before it.
pub struct Check<'a> {
    key: &'a [u8; 32],
    device: Uuid,
    /// The same person's other devices.
    others: Vec<Uuid>,
    before: DeviceReceipts,
    /// The newest valid receipt so far, before this upload or in it.
    floor: Option<DateTime<Utc>>,
    /// The newest event in this upload, receipts left out.
    newest: Option<DateTime<Utc>>,
}

impl<'a> Check<'a> {
    pub fn new(key: &'a [u8; 32], device: Uuid, before: DeviceReceipts, others: Vec<Uuid>) -> Self {
        Check {
            key,
            device,
            others,
            before,
            floor: before.chained_at,
            newest: None,
        }
    }

    /// Why `e`, the next new event in the chain, is set aside, if it is because of a
    /// receipt.
    pub fn event(&mut self, e: &Event) -> Option<&'static str> {
        if e.kind != EventKind::Receipt {
            self.newest = self.newest.max(Some(e.ts));
            let floor = self.floor?;
            return (e.ts < floor - Duration::seconds(RECEIPT_SLACK_SECS))
                .then_some("before_receipt");
        }
        let token = e.meta.receipt.as_deref().unwrap_or_default();
        let issued =
            receipt::verify(self.key, self.device, token).and_then(DateTime::from_timestamp_millis);
        if issued.is_some() {
            self.floor = self.floor.max(issued);
            return None;
        }
        let from_other = self
            .others
            .iter()
            .any(|d| receipt::verify(self.key, *d, token).is_some());
        (!from_other).then_some("receipt_invalid")
    }

    /// The device's receipts after this upload, and the receipt to hand it now, if it gets
    /// one. `now` is the server's clock.
    pub fn finish(self, now: DateTime<Utc>) -> (DeviceReceipts, Option<String>) {
        let mut after = DeviceReceipts {
            chained_at: self.floor,
            ..self.before
        };
        if let Some(issued) = self.before.issued_at {
            // In this upload or an earlier one.
            if self.floor.is_some_and(|c| c >= issued) {
                after.missed = 0;
            } else if self.newest.is_some_and(|t| t > issued + CLOCK_TOLERANCE) {
                // Made after the receipt reached the device (by a clock no more than a
                // little fast), yet sealed without it.
                after.missed = after.missed.saturating_add(1);
            }
        }
        let due = self.newest.is_some()
            && self
                .before
                .issued_at
                .is_none_or(|i| now - i >= Duration::seconds(RECEIPT_EVERY_SECS));
        if !due {
            return (after, None);
        }
        // Kept to the millisecond the receipt says, so the receipt coming back matches it.
        let at_ms = now.timestamp_millis();
        after.issued_at = DateTime::from_timestamp_millis(at_ms);
        let token = receipt::issue(self.key, self.device, at_ms);
        (after, Some(token))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use hindsight_core::event::Source;

    const KEY: [u8; 32] = [7; 32];

    fn at(secs: i64) -> DateTime<Utc> {
        DateTime::from_timestamp(1_800_000_000 + secs, 0).unwrap()
    }
    fn ev(secs: i64) -> Event {
        Event::new(at(secs), Source::ClaudeCode, EventKind::ToolUsed)
    }
    fn receipt_event(device: Uuid, issued: i64, recorded: i64) -> Event {
        let mut e = Event::new(at(recorded), Source::Daemon, EventKind::Receipt);
        e.meta.receipt = Some(receipt::issue(&KEY, device, at(issued).timestamp_millis()));
        e
    }
    fn reasons(check: &mut Check, events: &[Event]) -> Vec<Option<&'static str>> {
        events.iter().map(|e| check.event(e)).collect()
    }

    #[test]
    fn events_sealed_after_a_receipt_cant_be_dated_long_before_it() {
        let device = Uuid::now_v7();
        let mut check = Check::new(&KEY, device, DeviceReceipts::default(), vec![]);
        let slack = RECEIPT_SLACK_SECS;
        let got = reasons(
            &mut check,
            &[
                // Before the receipt in the chain: anything goes.
                ev(-86_400),
                receipt_event(device, 0, 2),
                ev(10),
                // A late interrupt, a slow clock: within the slack.
                ev(-slack),
                // Last week's work, made up today.
                ev(-slack - 1),
                ev(-86_400),
            ],
        );
        assert_eq!(
            got,
            [
                None,
                None,
                None,
                None,
                Some("before_receipt"),
                Some("before_receipt")
            ]
        );
        let (after, _) = check.finish(at(60));
        assert_eq!(after.chained_at, Some(at(0)));
    }

    #[test]
    fn a_receipt_chained_earlier_still_holds_later_uploads() {
        let device = Uuid::now_v7();
        let before = DeviceReceipts {
            issued_at: Some(at(0)),
            chained_at: Some(at(0)),
            missed: 0,
        };
        let mut check = Check::new(&KEY, device, before, vec![]);
        assert_eq!(
            reasons(&mut check, &[ev(100), ev(-3_600)]),
            [None, Some("before_receipt")]
        );
    }

    #[test]
    fn a_receipt_that_doesnt_check_out_holds_nothing() {
        let (device, other) = (Uuid::now_v7(), Uuid::now_v7());
        let mut forged = Event::new(at(0), Source::Daemon, EventKind::Receipt);
        forged.meta.receipt = Some(format!("{}.{}", at(0).timestamp_millis(), "a".repeat(64)));
        let mut check = Check::new(&KEY, device, DeviceReceipts::default(), vec![]);
        let got = reasons(
            &mut check,
            &[receipt_event(other, 0, 0), forged, ev(-86_400)],
        );
        assert_eq!(
            got,
            [Some("receipt_invalid"), Some("receipt_invalid"), None]
        );
        assert_eq!(check.finish(at(60)).0.chained_at, None);
    }

    #[test]
    fn a_receipt_from_the_same_persons_other_device_is_kept_and_holds_nothing() {
        let (device, old) = (Uuid::now_v7(), Uuid::now_v7());
        let mut check = Check::new(&KEY, device, DeviceReceipts::default(), vec![old]);
        assert_eq!(
            reasons(&mut check, &[receipt_event(old, 0, 0), ev(-86_400)]),
            [None, None]
        );
        assert_eq!(check.finish(at(60)).0.chained_at, None);
    }

    #[test]
    fn a_break_after_a_receipt_was_sealed_misses_nothing() {
        let device = Uuid::now_v7();
        let before = DeviceReceipts {
            issued_at: Some(at(0)),
            chained_at: Some(at(0)),
            missed: 0,
        };
        let mut check = Check::new(&KEY, device, before, vec![]);
        check.event(&ev(3_600));
        assert_eq!(check.finish(at(3_610)).0.missed, 0);
    }

    #[test]
    fn receipts_are_handed_out_for_new_events_at_most_every_five_minutes() {
        let device = Uuid::now_v7();
        // Nothing new: nothing to hand out.
        let check = Check::new(&KEY, device, DeviceReceipts::default(), vec![]);
        assert_eq!(check.finish(at(0)).1, None);
        // An upload holding only a receipt doesn't earn another one.
        let mut check = Check::new(&KEY, device, DeviceReceipts::default(), vec![]);
        check.event(&receipt_event(device, 0, 0));
        assert_eq!(check.finish(at(0)).1, None);

        let mut check = Check::new(&KEY, device, DeviceReceipts::default(), vec![]);
        check.event(&ev(0));
        let (after, token) = check.finish(at(0));
        let token = token.unwrap();
        assert_eq!(
            receipt::verify(&KEY, device, &token),
            Some(at(0).timestamp_millis())
        );
        assert_eq!(after.issued_at, Some(at(0)));

        let mut check = Check::new(&KEY, device, after, vec![]);
        check.event(&ev(60));
        assert_eq!(check.finish(at(RECEIPT_EVERY_SECS - 1)).1, None);
        let mut check = Check::new(&KEY, device, after, vec![]);
        check.event(&ev(60));
        assert!(check.finish(at(RECEIPT_EVERY_SECS)).1.is_some());
    }

    #[test]
    fn a_receipt_coming_back_matches_the_one_handed_out_to_the_millisecond() {
        let device = Uuid::now_v7();
        let now = at(0) + Duration::nanoseconds(123_456_789);
        let mut check = Check::new(&KEY, device, DeviceReceipts::default(), vec![]);
        check.event(&ev(0));
        let (handed, token) = check.finish(now);

        let mut back = Event::new(now, Source::Daemon, EventKind::Receipt);
        back.meta.receipt = token;
        let mut check = Check::new(&KEY, device, handed, vec![]);
        assert_eq!(check.event(&back), None);
        check.event(&ev(600));
        let (after, _) = check.finish(now + Duration::minutes(10));
        assert_eq!(after.missed, 0);
        assert_eq!(after.chained_at, handed.issued_at);
    }

    #[test]
    fn uploads_that_leave_out_their_receipt_are_counted_until_one_comes() {
        let device = Uuid::now_v7();
        let mut state = DeviceReceipts {
            issued_at: Some(at(0)),
            chained_at: None,
            missed: 0,
        };
        let upload = |state: DeviceReceipts, events: &[Event], now: i64| {
            let mut check = Check::new(&KEY, device, state, vec![]);
            for e in events {
                check.event(e);
            }
            check.finish(at(now)).0
        };
        // The rest of a backlog, made before the receipt: nothing missing.
        state = upload(state, &[ev(-30)], 10);
        assert_eq!(state.missed, 0);
        // Made after it, without it: twice in a row (each upload hands out a new one).
        state = upload(state, &[ev(400)], 410);
        assert_eq!((state.missed, state.issued_at), (1, Some(at(410))));
        state = upload(state, &[ev(800)], 810);
        assert_eq!((state.missed, state.issued_at), (2, Some(at(810))));
        // An older receipt doesn't make up for the newest one.
        state = upload(state, &[receipt_event(device, 410, 811), ev(1_200)], 1_210);
        assert_eq!(state.missed, 3);
        // The newest one (issued at 1210) comes back: the count starts over.
        state = upload(
            state,
            &[receipt_event(device, 1_210, 1_211), ev(1_300)],
            1_310,
        );
        assert_eq!(state.missed, 0);
    }
}
