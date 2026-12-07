-- 005: the outage switch becomes a failure lab with several simulated failure modes.
--
-- Additive: the old boolean stays and is kept in sync (true whenever a mode is set), so
-- existing rows keep their behaviour. Profiles that had the switch on get 'unavailable'.
-- Rollback (manual): ALTER TABLE users DROP COLUMN llm_failure_mode;

ALTER TABLE users ADD COLUMN llm_failure_mode TEXT NOT NULL DEFAULT 'none'
    CHECK (llm_failure_mode IN ('none', 'unavailable', 'timeout', 'rate_limited', 'auth', 'invalid_output', 'mid_loop'));

UPDATE users SET llm_failure_mode = 'unavailable' WHERE simulate_llm_failure;
