-- 006: per-turn timeline of LLM calls, provider attempts, tools and fallback (safe metadata only).
-- Rollback (manual): ALTER TABLE agent_runs DROP COLUMN trace;

ALTER TABLE agent_runs ADD COLUMN trace JSONB NOT NULL DEFAULT '[]'::jsonb;
