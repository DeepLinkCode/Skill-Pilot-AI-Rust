-- 004: Auth0 identities, server-side sessions, pending login flows and the theme preference.
--
-- Purely additive: no existing row is changed or deleted. Profiles created before this
-- migration (anonymous cookie profiles and old demo profiles) keep all their data but have
-- no identity, so no signed-in account can reach them.
-- Rollback (manual, loses only auth state):
--   DROP TABLE auth_login_flows, auth_sessions, user_identities; ALTER TABLE users DROP COLUMN theme;

ALTER TABLE users ADD COLUMN theme TEXT NOT NULL DEFAULT 'system'
    CHECK (theme IN ('system', 'light', 'dark'));

-- One external identity per profile, keyed by the stable OIDC pair (iss, sub).
-- Email and name are informational only and never used for lookups.
CREATE TABLE user_identities (
    id             BIGSERIAL PRIMARY KEY,
    user_id        BIGINT      NOT NULL UNIQUE REFERENCES users(id) ON DELETE CASCADE,
    issuer         TEXT        NOT NULL CHECK (length(issuer) BETWEEN 1 AND 255),
    subject        TEXT        NOT NULL CHECK (length(subject) BETWEEN 1 AND 255),
    email          TEXT        NOT NULL DEFAULT '' CHECK (length(email) <= 320),
    email_verified BOOLEAN     NOT NULL DEFAULT false,
    name           TEXT        NOT NULL DEFAULT '' CHECK (length(name) <= 200),
    created_at     TIMESTAMPTZ NOT NULL DEFAULT now(),
    last_login_at  TIMESTAMPTZ NOT NULL DEFAULT now(),
    UNIQUE (issuer, subject)
);

-- Server-side sessions. Only the SHA-256 of the random cookie token is stored.
CREATE TABLE auth_sessions (
    token_hash      BYTEA       PRIMARY KEY CHECK (length(token_hash) = 32),
    user_id         BIGINT      NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    created_at      TIMESTAMPTZ NOT NULL DEFAULT now(),
    last_seen_at    TIMESTAMPTZ NOT NULL DEFAULT now(),
    idle_expires_at TIMESTAMPTZ NOT NULL,
    expires_at      TIMESTAMPTZ NOT NULL,
    CHECK (idle_expires_at <= expires_at)
);
CREATE INDEX auth_sessions_user_idx ON auth_sessions (user_id);
CREATE INDEX auth_sessions_expiry_idx ON auth_sessions (expires_at);

-- In-flight Authorization Code + PKCE logins, consumed exactly once by the callback.
CREATE TABLE auth_login_flows (
    state_hash   BYTEA       PRIMARY KEY CHECK (length(state_hash) = 32),
    nonce        TEXT        NOT NULL,
    verifier     TEXT        NOT NULL,
    redirect_uri TEXT        NOT NULL,
    return_to    TEXT        NOT NULL DEFAULT '/',
    created_at   TIMESTAMPTZ NOT NULL DEFAULT now(),
    expires_at   TIMESTAMPTZ NOT NULL
);
CREATE INDEX auth_login_flows_expiry_idx ON auth_login_flows (expires_at);
