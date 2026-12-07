-- 007: changes the mentor proposes but the user must approve (replanning, moving a step back,
-- blocking or skipping it). Each row is single-use: only a pending row can be decided.
-- Rollback (manual): DROP TABLE agent_actions;

CREATE TABLE agent_actions (
    id          BIGSERIAL PRIMARY KEY,
    user_id     BIGINT      NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    message_id  BIGINT      REFERENCES agent_messages(id) ON DELETE CASCADE,
    tool        TEXT        NOT NULL,
    arguments   JSONB       NOT NULL,
    summary     TEXT        NOT NULL,
    status      TEXT        NOT NULL DEFAULT 'pending'
                CHECK (status IN ('pending', 'approved', 'rejected', 'failed', 'expired')),
    result      JSONB,
    error       TEXT        NOT NULL DEFAULT '',
    created_at  TIMESTAMPTZ NOT NULL DEFAULT now(),
    decided_at  TIMESTAMPTZ
);
CREATE INDEX agent_actions_user_idx ON agent_actions (user_id, message_id);
