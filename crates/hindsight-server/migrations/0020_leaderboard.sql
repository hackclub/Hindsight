-- Being on the leaderboard is its own choice, apart from Public stats. Accounts made from here
-- on start on it, with the switch in the app's setup; the ones that exist now were never shown
-- that switch, so they stay off until they turn it on.
ALTER TABLE users ADD COLUMN on_leaderboard boolean NOT NULL DEFAULT false;
ALTER TABLE users ALTER COLUMN on_leaderboard SET DEFAULT true;

-- The leaderboard adds up everyone's last day or week. The other indexes start with whose rows
-- they are, so without these each look would read all the history there is. Tokens are only on
-- finished runs, a small part of `events`.
CREATE INDEX credited_minutes_minute_idx ON credited_minutes (minute);
CREATE INDEX events_runs_ts_idx ON events (ts)
    WHERE body->>'kind' = 'agent_run_finished';
