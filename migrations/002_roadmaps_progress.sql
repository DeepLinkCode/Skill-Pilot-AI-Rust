-- 002: versioned learning paths, steps and progress history.

-- One row per roadmap version. Exactly one version per user is 'active';
-- older versions are kept as 'superseded' history and never deleted on replan.
CREATE TABLE learning_paths (
    id             BIGSERIAL PRIMARY KEY,
    user_id        BIGINT      NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    goal_id        BIGINT      REFERENCES goals(id) ON DELETE SET NULL,
    goal_title     TEXT        NOT NULL,
    version        INTEGER     NOT NULL CHECK (version >= 1),
    status         TEXT        NOT NULL CHECK (status IN ('active', 'superseded')),
    reason         TEXT        NOT NULL DEFAULT '',
    -- fingerprint of the goal + requirements this version was planned from; used to detect staleness.
    inputs_hash    TEXT        NOT NULL DEFAULT '',
    change_summary JSONB       NOT NULL DEFAULT '{}'::jsonb,
    created_at     TIMESTAMPTZ NOT NULL DEFAULT now(),
    UNIQUE (user_id, version)
);
CREATE UNIQUE INDEX learning_paths_one_active_idx ON learning_paths (user_id) WHERE status = 'active';

CREATE TABLE learning_steps (
    id                  BIGSERIAL PRIMARY KEY,
    path_id             BIGINT      NOT NULL REFERENCES learning_paths(id) ON DELETE CASCADE,
    position            INTEGER     NOT NULL CHECK (position >= 1),
    skill_id            INTEGER     NOT NULL REFERENCES skills(id),
    title               TEXT        NOT NULL,
    description         TEXT        NOT NULL,
    objectives          JSONB       NOT NULL DEFAULT '[]'::jsonb,
    prerequisite_skills INTEGER[]   NOT NULL DEFAULT '{}',
    from_level          SMALLINT    NOT NULL CHECK (from_level BETWEEN 0 AND 5),
    target_level        SMALLINT    NOT NULL CHECK (target_level BETWEEN 1 AND 5),
    estimated_hours     INTEGER     NOT NULL CHECK (estimated_hours > 0),
    assignment          JSONB       NOT NULL,
    completion_criteria TEXT        NOT NULL,
    status              TEXT        NOT NULL DEFAULT 'not_started'
                        CHECK (status IN ('not_started', 'in_progress', 'completed', 'blocked', 'skipped')),
    implied             BOOLEAN     NOT NULL DEFAULT false,
    carried_from        BIGINT      REFERENCES learning_steps(id) ON DELETE SET NULL,
    started_at          TIMESTAMPTZ,
    completed_at        TIMESTAMPTZ,
    created_at          TIMESTAMPTZ NOT NULL DEFAULT now(),
    updated_at          TIMESTAMPTZ NOT NULL DEFAULT now(),
    -- deferrable so two steps can swap positions inside one transaction.
    CONSTRAINT learning_steps_position_uniq UNIQUE (path_id, position) DEFERRABLE INITIALLY DEFERRED,
    UNIQUE (path_id, skill_id)
);
CREATE INDEX learning_steps_carried_idx ON learning_steps (carried_from);

CREATE TABLE progress_events (
    id          BIGSERIAL PRIMARY KEY,
    user_id     BIGINT      NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    step_id     BIGINT      NOT NULL REFERENCES learning_steps(id) ON DELETE CASCADE,
    from_status TEXT        NOT NULL,
    to_status   TEXT        NOT NULL,
    -- 'manual', 'assignment', 'agent' or 'replan'
    origin      TEXT        NOT NULL,
    note        TEXT        NOT NULL DEFAULT '',
    created_at  TIMESTAMPTZ NOT NULL DEFAULT now()
);
CREATE INDEX progress_events_user_idx ON progress_events (user_id, created_at DESC);
