-- 013: full tutorials for the Learning Library.
-- Tutorials are shared reference content keyed by (skill, from level, target level), so a
-- tutorial written once is reused by every learner on the same step; reading progress and quiz
-- results are per user. source_pages caches the text of the curated reference pages that
-- tutorials are researched from (only URLs from seeds/resources.json are ever fetched).
-- Rollback (manual): DROP TABLE tutorial_progress, tutorial_lessons, tutorials, source_pages;

CREATE TABLE source_pages (
    url         TEXT        PRIMARY KEY,
    ok          BOOLEAN     NOT NULL,
    title       TEXT        NOT NULL DEFAULT '',
    headings    JSONB       NOT NULL DEFAULT '[]',
    body        TEXT        NOT NULL DEFAULT '',
    error       TEXT        NOT NULL DEFAULT '',
    fetched_at  TIMESTAMPTZ NOT NULL DEFAULT now()
);

CREATE TABLE tutorials (
    id            BIGSERIAL   PRIMARY KEY,
    cache_key     TEXT        NOT NULL UNIQUE,
    skill_id      INTEGER     NOT NULL REFERENCES skills(id),
    from_level    SMALLINT    NOT NULL CHECK (from_level BETWEEN 0 AND 4),
    target_level  SMALLINT    NOT NULL CHECK (target_level BETWEEN 1 AND 5 AND target_level > from_level),
    status        TEXT        NOT NULL CHECK (status IN ('generating', 'ready', 'partial', 'failed')),
    stage         TEXT        NOT NULL DEFAULT '',
    -- 'curated' marks the labelled reading path built without AI.
    source        TEXT        NOT NULL DEFAULT 'llm' CHECK (source IN ('llm', 'curated')),
    notice        TEXT        NOT NULL DEFAULT '',
    outline       JSONB,
    sources       JSONB       NOT NULL DEFAULT '[]',
    model         TEXT        NOT NULL DEFAULT '',
    error_kind    TEXT        NOT NULL DEFAULT '',
    created_by    BIGINT      REFERENCES users(id) ON DELETE SET NULL,
    created_at    TIMESTAMPTZ NOT NULL DEFAULT now(),
    updated_at    TIMESTAMPTZ NOT NULL DEFAULT now()
);

CREATE TABLE tutorial_lessons (
    tutorial_id  BIGINT      NOT NULL REFERENCES tutorials(id) ON DELETE CASCADE,
    idx          SMALLINT    NOT NULL CHECK (idx >= 0),
    chapter      SMALLINT    NOT NULL CHECK (chapter >= 0),
    title        TEXT        NOT NULL,
    summary      TEXT        NOT NULL DEFAULT '',
    status       TEXT        NOT NULL CHECK (status IN ('pending', 'ready', 'failed')),
    body         JSONB,
    model        TEXT        NOT NULL DEFAULT '',
    error_kind   TEXT        NOT NULL DEFAULT '',
    copied_pct   SMALLINT    NOT NULL DEFAULT 0,
    words        INTEGER     NOT NULL DEFAULT 0,
    updated_at   TIMESTAMPTZ NOT NULL DEFAULT now(),
    PRIMARY KEY (tutorial_id, idx),
    CHECK ((status = 'ready') = (body IS NOT NULL))
);

CREATE TABLE tutorial_progress (
    user_id       BIGINT      NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    tutorial_id   BIGINT      NOT NULL REFERENCES tutorials(id) ON DELETE CASCADE,
    idx           SMALLINT    NOT NULL,
    completed_at  TIMESTAMPTZ,
    quiz_score    SMALLINT,
    quiz_total    SMALLINT,
    visited_at    TIMESTAMPTZ NOT NULL DEFAULT now(),
    PRIMARY KEY (user_id, tutorial_id, idx)
);

CREATE INDEX tutorial_progress_recent ON tutorial_progress (user_id, visited_at DESC);
