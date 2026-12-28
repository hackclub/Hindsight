-- Goes up whenever some of a person's cached rollups are dropped, because the events behind them
-- changed. A rollup worked out from events read before that isn't kept
-- (see `rollups::forget_days`).
ALTER TABLE users ADD COLUMN rollups_epoch bigint NOT NULL DEFAULT 0;
