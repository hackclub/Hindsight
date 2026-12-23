-- Testing: time spent trying out what you build, next to Hands-on and Watching. Older
-- minutes are filled in when the server recomputes them for the new crediting rules.
ALTER TABLE credited_minutes
    ADD COLUMN testing_s smallint NOT NULL DEFAULT 0 CHECK (testing_s BETWEEN 0 AND 60),
    -- What Postgres named the table's own check in 0002.
    DROP CONSTRAINT credited_minutes_check,
    ADD CONSTRAINT credited_minutes_effort_check
        CHECK (hands_on_s + watching_s + testing_s <= 60);
