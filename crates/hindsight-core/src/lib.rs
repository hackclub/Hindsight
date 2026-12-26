//! Shared types and logic for Hindsight.
//!
//! - [`app`]: the apps you work in, by the names the dashboard shows
//! - [`event`]: the versioned event schema (privacy-safe by construction)
//! - [`privacy`]: the only sanctioned way to turn user text into event metadata
//! - [`chain`]: the tamper-evident hash chain over event batches
//! - [`evidence`]: commitments to snapshot pictures, revealed only when you choose
//! - [`receipt`]: the server's clock, sealed into a device's chain after each upload
//! - [`attention`]: attention-window crediting (Hands-on, Watching, Testing, Unattended)
//! - [`testing`]: the part of it that credits trying out what you build
//! - [`files`]: credited time split by the file you were on, for reviewers
//! - [`recap`]: per-day totals built on [`attention`], shared by daemon and server
//! - [`rollup`]: one device's day for the dashboard, built by the daemon and the server
//! - [`pricing`]: what agent tokens cost at API prices
//! - [`api`]: wire types shared by daemon, server and desktop app

pub mod api;
pub mod app;
pub mod attention;
pub mod chain;
pub mod event;
pub mod evidence;
pub mod files;
pub mod pricing;
pub mod privacy;
pub mod recap;
pub mod receipt;
pub mod rollup;
pub mod testing;

pub use event::{
    Check, CheckResult, CheckTool, Event, EventKind, EventMeta, Source, TestKind, SCHEMA_VERSION,
};
