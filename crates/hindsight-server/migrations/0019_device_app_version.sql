-- The Hindsight version each device last sent (the `Hindsight-Version` header, or the
-- daemon's `User-Agent` from before it), kept up to date with `last_seen_at`, so we can see
-- which versions people run. NULL until the device next talks to the server.
ALTER TABLE devices
    ADD COLUMN app_version text CHECK (app_version IS NULL OR length(app_version) <= 32);
