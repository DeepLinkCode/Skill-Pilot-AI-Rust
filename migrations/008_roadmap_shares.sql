-- 008: read-only share links for a learner's active roadmap. Only a keyed hash of the token is
-- stored; one active link per user; revoking deletes it. The public page shows the goal and
-- milestones, never the profile, skills, submissions or mentor history.
-- Rollback (manual): DROP TABLE roadmap_shares;

CREATE TABLE roadmap_shares (
    user_id     BIGINT      PRIMARY KEY REFERENCES users(id) ON DELETE CASCADE,
    token_hash  BYTEA       NOT NULL UNIQUE,
    show_name   BOOLEAN     NOT NULL DEFAULT false,
    created_at  TIMESTAMPTZ NOT NULL DEFAULT now()
);
