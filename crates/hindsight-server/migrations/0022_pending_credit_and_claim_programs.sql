-- Uploaded events still to be credited. Crediting runs after an upload is stored, and a device
-- never sends the same events again, so what is left to do is written down with them (see
-- `credit::note_pending`) and dropped once done.
CREATE TABLE credit_pending (
    id       bigserial PRIMARY KEY,
    user_id  uuid NOT NULL REFERENCES users (id) ON DELETE CASCADE,
    first_ts timestamptz NOT NULL,                       -- the oldest event of the upload
    last_ts  timestamptz NOT NULL                        -- and the newest
);
CREATE INDEX credit_pending_user_idx ON credit_pending (user_id);

-- A ship id is the program's own, so two programs may use the same one. The program is the
-- OAuth app that made the claim, or the owner of the API key: a key can be replaced and still
-- be the same program. Claims whose key or app is gone count as a program of their own.
ALTER TABLE claims ADD COLUMN program_id uuid;
UPDATE claims c SET program_id = COALESCE(
    c.created_by_app,
    (SELECT k.user_id FROM api_keys k WHERE k.id = c.created_by_key),
    c.id
);
ALTER TABLE claims ALTER COLUMN program_id SET NOT NULL;
DROP INDEX claims_ref_key;
CREATE UNIQUE INDEX claims_ref_key ON claims (user_id, program_id, external_ref)
    WHERE external_ref IS NOT NULL;
