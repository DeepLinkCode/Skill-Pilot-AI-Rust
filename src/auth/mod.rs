//! Sign-in: OIDC (Auth0) Authorization Code + PKCE, the mapping from a stable external identity
//! (issuer, subject) to a profile, server-side sessions, and avatars.
//!
//! Secrets never leave the server: the browser holds only a random session token, the database
//! stores only a keyed hash of it, and ID/access tokens are discarded after verification.

pub mod oidc;

use std::time::Duration;

use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use chrono::{DateTime, Utc};
use hmac::{Hmac, Mac};
use sha2::{Digest, Sha256};
use sqlx::{PgPool, Row};

use crate::apperr::{AppError, AppResult};

/// How long a user may take on the Universal Login page.
pub const FLOW_TTL: Duration = Duration::from_secs(600);
/// Limits how often a session's sliding idle expiry is written back.
const RENEW_AFTER_SECS: i64 = 300;

/// Random URL-safe token with 256 bits of entropy.
pub fn new_token() -> String {
    let b: [u8; 32] = rand::random();
    URL_SAFE_NO_PAD.encode(b)
}

#[derive(Debug, Clone)]
pub struct Session {
    pub user_id: i64,
    pub idle_expires_at: DateTime<Utc>,
    pub expires_at: DateTime<Utc>,
}

/// An in-flight Authorization Code + PKCE login.
#[derive(Debug, Clone, Default)]
pub struct Flow {
    pub state: String,
    pub nonce: String,
    pub verifier: String,
    pub redirect_uri: String,
    pub return_to: String,
}

/// The verified subset of ID-token claims SkillPilot keeps.
#[derive(Debug, Clone, Default)]
pub struct Identity {
    pub issuer: String,
    pub subject: String,
    pub email: String,
    pub email_verified: bool,
    pub name: String,
    /// Provider profile photo URL (informational; see `avatar_url`).
    pub picture: String,
}

impl Identity {
    /// Trims and bounds the informational fields and checks the stable key.
    pub fn normalize(&mut self) -> Result<(), &'static str> {
        self.issuer = self.issuer.trim().into();
        self.subject = self.subject.trim().into();
        if self.issuer.is_empty()
            || self.subject.is_empty()
            || self.issuer.len() > 255
            || self.subject.len() > 255
        {
            return Err("identity needs issuer and subject");
        }
        self.email = clip(&self.email.trim().to_lowercase(), 320);
        self.name = clip(self.name.trim(), 200);
        if self.picture.len() > 2048 {
            self.picture.clear();
        }
        Ok(())
    }
}

fn clip(s: &str, n: usize) -> String {
    let mut out = String::new();
    for c in s.chars() {
        if out.len() + c.len_utf8() > n {
            break;
        }
        out.push(c);
    }
    out
}

/// Image origins avatars may load from; the CSP img-src lists exactly these.
pub const AVATAR_HOSTS: [&str; 4] = [
    "https://*.googleusercontent.com",
    "https://avatars.githubusercontent.com",
    "https://gravatar.com",
    "https://*.gravatar.com",
];

/// The provider's photo (Google, GitHub) first, then Gravatar for a verified email (d=404 so a
/// missing Gravatar fails and the UI shows initials), else "".
pub fn avatar_url(id: &Identity) -> String {
    if let Some(p) = provider_picture(&id.picture) {
        return p;
    }
    let email = id.email.trim().to_lowercase();
    if email.is_empty() || !id.email_verified {
        return String::new();
    }
    format!(
        "https://gravatar.com/avatar/{}?s=80&d=404",
        hex::encode(Sha256::digest(email.as_bytes()))
    )
}

/// Keeps a picture only if it is https on an allowed host. Auth0's default for password accounts
/// is a Gravatar with its own initials image; it is skipped so our lookup applies instead.
fn provider_picture(raw: &str) -> Option<String> {
    let u = url::Url::parse(raw.trim()).ok()?;
    if u.scheme() != "https" || !u.username().is_empty() || raw.len() > 2048 {
        return None;
    }
    let host = u.host_str()?.to_lowercase();
    (host.ends_with(".googleusercontent.com") || host == "avatars.githubusercontent.com")
        .then(|| u.to_string())
}

/// Keeps only same-site relative paths, so a login never redirects off-site.
pub fn safe_return_to(p: &str) -> String {
    let bad = p.is_empty()
        || p.len() > 512
        || !p.starts_with('/')
        || p.starts_with("//")
        || p.contains(['\\', '\r', '\n', '\t'])
        || p.starts_with("/login")
        || p.starts_with("/callback")
        || p.starts_with("/logout");
    if bad { "/".into() } else { p.into() }
}

/// Persists identities, sessions and pending login flows.
#[derive(Clone)]
pub struct Store {
    pool: PgPool,
    key: Vec<u8>,
}

impl Store {
    /// `key` (SESSION_SECRET) keys the token hashes, so a database dump alone cannot become a cookie.
    pub fn new(pool: PgPool, key: Vec<u8>) -> Self {
        Self { pool, key }
    }

    fn hash(&self, token: &str) -> Vec<u8> {
        let mut m =
            <Hmac<Sha256> as Mac>::new_from_slice(&self.key).expect("hmac accepts any key length");
        m.update(token.as_bytes());
        m.finalize().into_bytes().to_vec()
    }

    pub async fn create_session(
        &self,
        user_id: i64,
        idle: Duration,
        max_life: Duration,
    ) -> AppResult<(String, Session)> {
        let token = new_token();
        let r = sqlx::query(
            "INSERT INTO auth_sessions (token_hash, user_id, idle_expires_at, expires_at)
             VALUES ($1, $2, now() + make_interval(secs => $3), now() + make_interval(secs => $4))
             RETURNING idle_expires_at, expires_at",
        )
        .bind(self.hash(&token))
        .bind(user_id)
        .bind(idle.as_secs_f64())
        .bind(idle.max(max_life).as_secs_f64())
        .fetch_one(&self.pool)
        .await?;
        Ok((
            token,
            Session {
                user_id,
                idle_expires_at: r.get(0),
                expires_at: r.get(1),
            },
        ))
    }

    /// Verifies `token` and slides its idle expiry forward (never past the absolute expiry).
    /// `Ok(None)` means unknown, expired or revoked.
    pub async fn session(&self, token: &str, idle: Duration) -> AppResult<Option<Session>> {
        if token.is_empty() || token.len() > 128 {
            return Ok(None);
        }
        let h = self.hash(token);
        let Some(r) = sqlx::query(
            "SELECT user_id, idle_expires_at, expires_at, EXTRACT(EPOCH FROM now() - last_seen_at)::bigint FROM auth_sessions
             WHERE token_hash = $1 AND idle_expires_at > now() AND expires_at > now()",
        )
        .bind(&h)
        .fetch_optional(&self.pool)
        .await?
        else {
            return Ok(None);
        };
        let mut s = Session {
            user_id: r.get(0),
            idle_expires_at: r.get(1),
            expires_at: r.get(2),
        };
        let age: i64 = r.get(3);
        if age >= RENEW_AFTER_SECS {
            if let Some(x) = sqlx::query_scalar::<_, DateTime<Utc>>(
                "UPDATE auth_sessions SET last_seen_at = now(), idle_expires_at = LEAST(now() + make_interval(secs => $2), expires_at)
                 WHERE token_hash = $1 RETURNING idle_expires_at",
            )
            .bind(&h)
            .bind(idle.as_secs_f64())
            .fetch_optional(&self.pool)
            .await?
            {
                s.idle_expires_at = x;
            }
        }
        Ok(Some(s))
    }

    pub async fn delete_session(&self, token: &str) -> AppResult<()> {
        if !token.is_empty() {
            sqlx::query("DELETE FROM auth_sessions WHERE token_hash = $1")
                .bind(self.hash(token))
                .execute(&self.pool)
                .await?;
        }
        Ok(())
    }

    /// Removes expired sessions and abandoned login flows.
    pub async fn purge(&self) -> AppResult<u64> {
        let a = sqlx::query(
            "DELETE FROM auth_sessions WHERE expires_at <= now() OR idle_expires_at <= now()",
        )
        .execute(&self.pool)
        .await?;
        let b = sqlx::query("DELETE FROM auth_login_flows WHERE expires_at <= now()")
            .execute(&self.pool)
            .await?;
        Ok(a.rows_affected() + b.rows_affected())
    }

    pub async fn save_flow(&self, f: &Flow) -> AppResult<()> {
        sqlx::query(
            "INSERT INTO auth_login_flows (state_hash, nonce, verifier, redirect_uri, return_to, expires_at)
             VALUES ($1, $2, $3, $4, $5, now() + make_interval(secs => $6))",
        )
        .bind(self.hash(&f.state))
        .bind(&f.nonce)
        .bind(&f.verifier)
        .bind(&f.redirect_uri)
        .bind(safe_return_to(&f.return_to))
        .bind(FLOW_TTL.as_secs_f64())
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// Consumes the pending login for `state`; single use, expired flows are not returned.
    pub async fn take_flow(&self, state: &str) -> AppResult<Flow> {
        if state.is_empty() || state.len() > 128 {
            return Err(AppError::NotFound);
        }
        let r = sqlx::query("DELETE FROM auth_login_flows WHERE state_hash = $1 RETURNING nonce, verifier, redirect_uri, return_to, expires_at <= now()")
            .bind(self.hash(state))
            .fetch_optional(&self.pool)
            .await?
            .ok_or(AppError::NotFound)?;
        if r.get::<bool, _>(4) {
            return Err(AppError::NotFound);
        }
        Ok(Flow {
            state: state.into(),
            nonce: r.get(0),
            verifier: r.get(1),
            redirect_uri: r.get(2),
            return_to: r.get(3),
        })
    }

    /// The profile linked to (issuer, subject); refreshes the informational claims.
    pub async fn user_for(&self, id: &Identity) -> AppResult<i64> {
        sqlx::query_scalar(
            "UPDATE user_identities SET email = $3, email_verified = $4, name = $5, picture = $6, last_login_at = now()
             WHERE issuer = $1 AND subject = $2 RETURNING user_id",
        )
        .bind(&id.issuer)
        .bind(&id.subject)
        .bind(&id.email)
        .bind(id.email_verified)
        .bind(&id.name)
        .bind(&id.picture)
        .fetch_optional(&self.pool)
        .await?
        .ok_or(AppError::NotFound)
    }

    /// Attaches `id` to `user_id`. If a parallel request linked it first, returns that owner and
    /// `false` so the caller can discard the profile it created.
    pub async fn link(&self, user_id: i64, id: &Identity) -> AppResult<(i64, bool)> {
        let r: Option<i64> = sqlx::query_scalar(
            "INSERT INTO user_identities (user_id, issuer, subject, email, email_verified, name, picture)
             VALUES ($1, $2, $3, $4, $5, $6, $7) ON CONFLICT (issuer, subject) DO NOTHING RETURNING user_id",
        )
        .bind(user_id)
        .bind(&id.issuer)
        .bind(&id.subject)
        .bind(&id.email)
        .bind(id.email_verified)
        .bind(&id.name)
        .bind(&id.picture)
        .fetch_optional(&self.pool)
        .await?;
        match r {
            Some(o) => Ok((o, true)),
            None => Ok((self.user_for(id).await?, false)),
        }
    }

    /// Moves the identity of `from` to `to` (demo reset). The old profile is kept, unlinked.
    pub async fn relink(&self, from: i64, to: i64) -> AppResult<()> {
        let mut tx = self.pool.begin().await?;
        let r = sqlx::query("UPDATE user_identities SET user_id = $2 WHERE user_id = $1")
            .bind(from)
            .bind(to)
            .execute(&mut *tx)
            .await?;
        if r.rows_affected() == 0 {
            return Err(AppError::NotFound);
        }
        sqlx::query("DELETE FROM auth_sessions WHERE user_id = $1")
            .bind(from)
            .execute(&mut *tx)
            .await?;
        tx.commit().await?;
        Ok(())
    }

    pub async fn identity_of(&self, user_id: i64) -> AppResult<Identity> {
        let r = sqlx::query("SELECT issuer, subject, email, email_verified, name, picture FROM user_identities WHERE user_id = $1")
            .bind(user_id)
            .fetch_optional(&self.pool)
            .await?
            .ok_or(AppError::NotFound)?;
        Ok(Identity {
            issuer: r.get(0),
            subject: r.get(1),
            email: r.get(2),
            email_verified: r.get(3),
            name: r.get(4),
            picture: r.get(5),
        })
    }
}

/// Matches a verified email or an exact "provider|id" subject against an account list.
pub fn match_account(list: &[String], id: &Identity) -> bool {
    list.iter().any(|e| {
        if e.contains('|') {
            *e == id.subject.to_lowercase()
        } else {
            id.email_verified && !id.email.is_empty() && *e == id.email
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn avatar_prefers_provider_then_gravatar_then_none() {
        let mut id = Identity {
            email: "alex@example.com".into(),
            email_verified: true,
            ..Default::default()
        };
        id.picture = "https://lh3.googleusercontent.com/a/x".into();
        assert!(avatar_url(&id).starts_with("https://lh3.googleusercontent.com"));
        id.picture =
            "https://s.gravatar.com/avatar/abc?d=https%3A%2F%2Fcdn.auth0.com%2Favatars%2Fal.png"
                .into();
        assert_eq!(
            avatar_url(&id),
            "https://gravatar.com/avatar/6db61e6dcbcf2390e4a46af426f26a133a3bee45021422fc7ae86e9136f14110?s=80&d=404"
        );
        id.email_verified = false;
        assert_eq!(avatar_url(&id), "");
        id.picture = "http://avatars.githubusercontent.com/u/1".into();
        assert_eq!(avatar_url(&id), "");
    }

    #[test]
    fn return_to_is_same_site_only() {
        assert_eq!(safe_return_to("/roadmap?x=1"), "/roadmap?x=1");
        for bad in [
            "",
            "//evil.com",
            "https://evil.com",
            "/login?next=/",
            "/\\evil",
            "/a\nb",
        ] {
            assert_eq!(safe_return_to(bad), "/", "{bad:?}");
        }
    }

    #[test]
    fn accounts_match_verified_email_or_subject() {
        let id = Identity {
            subject: "auth0|ABC".into(),
            email: "a@b.c".into(),
            email_verified: true,
            ..Default::default()
        };
        assert!(match_account(&["a@b.c".into()], &id));
        assert!(match_account(&["auth0|abc".into()], &id));
        let unverified = Identity {
            email_verified: false,
            ..id
        };
        assert!(!match_account(&["a@b.c".into()], &unverified));
    }
}
