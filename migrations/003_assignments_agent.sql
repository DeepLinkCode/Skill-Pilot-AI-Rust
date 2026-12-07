-- 003: assignment submissions, evaluations and agent conversation/run logs.

CREATE TABLE assignment_submissions (
    id           BIGSERIAL PRIMARY KEY,
    user_id      BIGINT      NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    step_id      BIGINT      NOT NULL REFERENCES learning_steps(id) ON DELETE CASCADE,
    content      TEXT        NOT NULL CHECK (length(content) BETWEEN 1 AND 20000),
    content_hash TEXT        NOT NULL,
    created_at   TIMESTAMPTZ NOT NULL DEFAULT now(),
    UNIQUE (step_id, content_hash)
);

CREATE TABLE assignment_evaluations (
    id              BIGSERIAL PRIMARY KEY,
    submission_id   BIGINT      NOT NULL UNIQUE REFERENCES assignment_submissions(id) ON DELETE CASCADE,
    score           SMALLINT    NOT NULL CHECK (score BETWEEN 0 AND 100),
    passed          BOOLEAN     NOT NULL,
    strengths       JSONB       NOT NULL DEFAULT '[]'::jsonb,
    issues          JSONB       NOT NULL DEFAULT '[]'::jsonb,
    recommendations JSONB       NOT NULL DEFAULT '[]'::jsonb,
    next_action     TEXT        NOT NULL DEFAULT '',
    -- 'llm' = validated model output; 'heuristic' = deterministic rubric fallback.
    source          TEXT        NOT NULL CHECK (source IN ('llm', 'heuristic')),
    model           TEXT        NOT NULL DEFAULT '',
    notice          TEXT        NOT NULL DEFAULT '',
    created_at      TIMESTAMPTZ NOT NULL DEFAULT now()
);

CREATE TABLE agent_messages (
    id         BIGSERIAL PRIMARY KEY,
    user_id    BIGINT      NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    role       TEXT        NOT NULL CHECK (role IN ('user', 'assistant')),
    content    TEXT        NOT NULL,
    -- for assistant messages: 'llm' or 'fallback'
    mode       TEXT        NOT NULL DEFAULT '',
    created_at TIMESTAMPTZ NOT NULL DEFAULT now()
);
CREATE INDEX agent_messages_user_idx ON agent_messages (user_id, id);

CREATE TABLE agent_runs (
    id          BIGSERIAL PRIMARY KEY,
    user_id     BIGINT      NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    message_id  BIGINT      REFERENCES agent_messages(id) ON DELETE SET NULL,
    mode        TEXT        NOT NULL CHECK (mode IN ('llm', 'fallback')),
    provider    TEXT        NOT NULL DEFAULT '',
    model       TEXT        NOT NULL DEFAULT '',
    tool_calls  JSONB       NOT NULL DEFAULT '[]'::jsonb,
    error       TEXT        NOT NULL DEFAULT '',
    latency_ms  INTEGER     NOT NULL DEFAULT 0,
    created_at  TIMESTAMPTZ NOT NULL DEFAULT now()
);
CREATE INDEX agent_runs_user_idx ON agent_runs (user_id, created_at DESC);

-- Demo aid: when true the mentor's provider is replaced by one that fails, exercising the real fallback path.
ALTER TABLE users ADD COLUMN simulate_llm_failure BOOLEAN NOT NULL DEFAULT false;

