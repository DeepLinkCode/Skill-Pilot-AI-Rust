-- 001: skill taxonomy, developer profiles and goals.

CREATE TABLE skills (
    id          INTEGER PRIMARY KEY,
    name        TEXT        NOT NULL,
    parent_id   INTEGER     REFERENCES skills(id) ON DELETE SET NULL,
    -- 'official' rows come from the starter skills.json; 'extension' rows are SkillPilot additions.
    source      TEXT        NOT NULL CHECK (source IN ('official', 'extension')),
    created_at  TIMESTAMPTZ NOT NULL DEFAULT now(),
    CHECK (parent_id IS NULL OR parent_id <> id)
);
CREATE UNIQUE INDEX skills_name_lower_idx ON skills (lower(name));
CREATE INDEX skills_parent_idx ON skills (parent_id);

-- Curated learning prerequisites. parent_id is only a taxonomy category, so
-- "needs X before Y" lives in its own edge table.
CREATE TABLE skill_prerequisites (
    skill_id        INTEGER NOT NULL REFERENCES skills(id) ON DELETE CASCADE,
    prerequisite_id INTEGER NOT NULL REFERENCES skills(id) ON DELETE CASCADE,
    PRIMARY KEY (skill_id, prerequisite_id),
    CHECK (skill_id <> prerequisite_id)
);

CREATE TABLE users (
    id               BIGSERIAL PRIMARY KEY,
    display_name     TEXT             NOT NULL CHECK (length(display_name) BETWEEN 1 AND 80),
    job_title        TEXT             NOT NULL DEFAULT '' CHECK (length(job_title) <= 120),
    experience_years DOUBLE PRECISION NOT NULL DEFAULT 0 CHECK (experience_years BETWEEN 0 AND 60),
    career_goal      TEXT             NOT NULL DEFAULT '' CHECK (length(career_goal) <= 500),
    hours_per_week   INTEGER          NOT NULL DEFAULT 6 CHECK (hours_per_week BETWEEN 1 AND 60),
    learning_style   TEXT             NOT NULL DEFAULT 'hands-on'
                     CHECK (learning_style IN ('hands-on', 'reading', 'video', 'mixed')),
    is_demo          BOOLEAN          NOT NULL DEFAULT false,
    active_goal_id   BIGINT,
    created_at       TIMESTAMPTZ      NOT NULL DEFAULT now(),
    updated_at       TIMESTAMPTZ      NOT NULL DEFAULT now()
);

CREATE TABLE user_skills (
    user_id     BIGINT           NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    skill_id    INTEGER          NOT NULL REFERENCES skills(id),
    proficiency SMALLINT         NOT NULL CHECK (proficiency BETWEEN 1 AND 5),
    years       DOUBLE PRECISION NOT NULL DEFAULT 0 CHECK (years BETWEEN 0 AND 60),
    -- 'self' = entered by the user; 'milestone' = the user accepted a level
    -- suggested by a completed roadmap milestone.
    source      TEXT             NOT NULL DEFAULT 'self' CHECK (source IN ('self', 'milestone')),
    created_at  TIMESTAMPTZ      NOT NULL DEFAULT now(),
    updated_at  TIMESTAMPTZ      NOT NULL DEFAULT now(),
    PRIMARY KEY (user_id, skill_id)
);

-- Goals with user_id NULL are read-only templates; users get editable copies.
CREATE TABLE goals (
    id           BIGSERIAL PRIMARY KEY,
    user_id      BIGINT      REFERENCES users(id) ON DELETE CASCADE,
    template_key TEXT,
    kind         TEXT        NOT NULL CHECK (kind IN ('role', 'stack', 'project', 'transition')),
    title        TEXT        NOT NULL CHECK (length(title) BETWEEN 1 AND 120),
    description  TEXT        NOT NULL DEFAULT '' CHECK (length(description) <= 1000),
    created_at   TIMESTAMPTZ NOT NULL DEFAULT now(),
    updated_at   TIMESTAMPTZ NOT NULL DEFAULT now()
);
CREATE UNIQUE INDEX goals_template_key_idx ON goals (template_key) WHERE user_id IS NULL;
CREATE INDEX goals_user_idx ON goals (user_id);

ALTER TABLE users
    ADD CONSTRAINT users_active_goal_fk FOREIGN KEY (active_goal_id) REFERENCES goals(id) ON DELETE SET NULL;

CREATE TABLE goal_skills (
    goal_id      BIGINT   NOT NULL REFERENCES goals(id) ON DELETE CASCADE,
    skill_id     INTEGER  NOT NULL REFERENCES skills(id),
    target_level SMALLINT NOT NULL CHECK (target_level BETWEEN 1 AND 5),
    PRIMARY KEY (goal_id, skill_id)
);
