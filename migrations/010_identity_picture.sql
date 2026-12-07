-- 010: keep the identity provider's profile picture URL (Google, GitHub) for the avatar.
-- Informational only, like email and name; refreshed on every sign-in.
-- Rollback (manual): ALTER TABLE user_identities DROP COLUMN picture;

ALTER TABLE user_identities ADD COLUMN picture TEXT NOT NULL DEFAULT '';
