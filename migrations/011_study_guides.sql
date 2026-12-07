-- 011: cached study guides for the Learning Library, one per user and milestone content.
-- cache_key hashes the skill, levels and assignment, so a replan that keeps the milestone
-- keeps its guide. Rollback (manual): DROP TABLE study_guides;

CREATE TABLE study_guides (
    user_id     BIGINT      NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    cache_key   TEXT        NOT NULL,
    skill_id    INTEGER     NOT NULL REFERENCES skills(id),
    guide       JSONB       NOT NULL,
    source      TEXT        NOT NULL CHECK (source IN ('llm', 'curated')),
    created_at  TIMESTAMPTZ NOT NULL DEFAULT now(),
    PRIMARY KEY (user_id, cache_key)
);
