-- 012: AI providers and the model chain, managed from Settings by admins.
-- API keys are stored encrypted (AES-256-GCM, key derived from SETTINGS_ENCRYPTION_KEY or
-- SESSION_SECRET); only the last four characters are kept in clear for display.
-- Rollback (manual): DROP TABLE ai_chain, ai_providers;

CREATE TABLE ai_providers (
    id          BIGSERIAL PRIMARY KEY,
    name        TEXT        NOT NULL CHECK (length(name) BETWEEN 1 AND 60),
    api         TEXT        NOT NULL CHECK (api IN ('openai', 'anthropic')),
    base_url    TEXT        NOT NULL,
    key_cipher  BYTEA,
    key_hint    TEXT        NOT NULL DEFAULT '',
    created_at  TIMESTAMPTZ NOT NULL DEFAULT now(),
    updated_at  TIMESTAMPTZ NOT NULL DEFAULT now()
);

-- Ordered model chain: position 0 is the primary, the rest are fallbacks (any provider).
CREATE TABLE ai_chain (
    position     SMALLINT PRIMARY KEY CHECK (position BETWEEN 0 AND 4),
    provider_id  BIGINT   NOT NULL REFERENCES ai_providers(id) ON DELETE CASCADE,
    model        TEXT     NOT NULL CHECK (length(model) BETWEEN 1 AND 200)
);
