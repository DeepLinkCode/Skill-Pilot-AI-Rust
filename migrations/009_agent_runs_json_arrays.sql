-- 009: older agent runs that executed no tools stored tool_calls as the JSON scalar null,
-- which broke per-user run statistics. Normalise them to an empty array and forbid scalars.
-- Rollback (manual): ALTER TABLE agent_runs DROP CONSTRAINT agent_runs_arrays;

UPDATE agent_runs SET tool_calls = '[]'::jsonb WHERE jsonb_typeof(tool_calls) <> 'array';
UPDATE agent_runs SET trace = '[]'::jsonb WHERE jsonb_typeof(trace) <> 'array';
ALTER TABLE agent_runs ADD CONSTRAINT agent_runs_arrays
    CHECK (jsonb_typeof(tool_calls) = 'array' AND jsonb_typeof(trace) = 'array');
