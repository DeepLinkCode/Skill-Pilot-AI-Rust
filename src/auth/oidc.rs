//! OpenID Connect relying party for Auth0: Authorization Code + PKCE (S256), state and nonce,
//! server-side code exchange and ID-token verification (signature via JWKS, issuer, audience,
//! expiry, nonce). Discovery is lazy and retried, so an IdP outage does not stop startup.

use std::time::Duration;

use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use jsonwebtoken::{Algorithm, DecodingKey, Validation, decode, decode_header, jwk::JwkSet};
use serde::Deserialize;
use sha2::{Digest, Sha256};
use tokio::sync::RwLock;

use super::{Flow, Identity, new_token};

#[derive(Debug, thiserror::Error)]
pub enum OidcError {
    #[error("oidc discovery: {0}")]
    Discovery(String),
    #[error("token exchange: {0}")]
    Exchange(String),
    #[error("id token failed verification: {0}")]
    InvalidToken(String),
}

#[derive(Debug, Clone)]
pub struct OidcConfig {
    /// e.g. https://tenant.us.auth0.com/
    pub issuer: String,
    pub client_id: String,
    pub client_secret: String,
    pub scopes: Vec<String>,
}

#[derive(Debug, Clone, Deserialize)]
struct Discovery {
    issuer: String,
    authorization_endpoint: String,
    token_endpoint: String,
    jwks_uri: String,
}

struct Provider {
    meta: Discovery,
    jwks: JwkSet,
}

pub struct Oidc {
    cfg: OidcConfig,
    http: reqwest::Client,
    provider: RwLock<Option<std::sync::Arc<Provider>>>,
}

#[derive(Deserialize)]
struct Claims {
    sub: String,
    iss: String,
    #[serde(default)]
    nonce: String,
    #[serde(default)]
    email: String,
    #[serde(default)]
    email_verified: bool,
    #[serde(default)]
    name: String,
    #[serde(default)]
    nickname: String,
    #[serde(default)]
    picture: String,
}

/// PKCE S256 challenge for `verifier`.
pub fn challenge(verifier: &str) -> String {
    URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.as_bytes()))
}

impl Oidc {
    pub fn new(cfg: OidcConfig, http: reqwest::Client) -> Self {
        Self {
            cfg,
            http,
            provider: RwLock::new(None),
        }
    }

    async fn provider(&self) -> Result<std::sync::Arc<Provider>, OidcError> {
        if let Some(p) = self.provider.read().await.as_ref() {
            return Ok(p.clone());
        }
        let mut guard = self.provider.write().await;
        if let Some(p) = guard.as_ref() {
            return Ok(p.clone());
        }
        let p = std::sync::Arc::new(self.discover().await?);
        *guard = Some(p.clone());
        Ok(p)
    }

    async fn discover(&self) -> Result<Provider, OidcError> {
        let url = format!(
            "{}/.well-known/openid-configuration",
            self.cfg.issuer.trim_end_matches('/')
        );
        let d = |e: reqwest::Error| OidcError::Discovery(e.without_url().to_string());
        let meta: Discovery = self
            .http
            .get(url)
            .timeout(Duration::from_secs(10))
            .send()
            .await
            .map_err(d)?
            .error_for_status()
            .map_err(d)?
            .json()
            .await
            .map_err(d)?;
        if meta.issuer.trim_end_matches('/') != self.cfg.issuer.trim_end_matches('/') {
            return Err(OidcError::Discovery("issuer mismatch".into()));
        }
        let jwks: JwkSet = self
            .http
            .get(&meta.jwks_uri)
            .timeout(Duration::from_secs(10))
            .send()
            .await
            .map_err(d)?
            .error_for_status()
            .map_err(d)?
            .json()
            .await
            .map_err(d)?;
        Ok(Provider { meta, jwks })
    }

    /// Starts a login: the provider URL to redirect to and the flow to persist.
    pub async fn auth_code_url(
        &self,
        redirect_uri: &str,
        return_to: &str,
        screen_hint: Option<&str>,
    ) -> Result<(String, Flow), OidcError> {
        let p = self.provider().await?;
        let f = Flow {
            state: new_token(),
            nonce: new_token(),
            verifier: new_token(),
            redirect_uri: redirect_uri.into(),
            return_to: return_to.into(),
        };
        let mut u = url::Url::parse(&p.meta.authorization_endpoint)
            .map_err(|e| OidcError::Discovery(e.to_string()))?;
        {
            let mut q = u.query_pairs_mut();
            q.append_pair("response_type", "code")
                .append_pair("client_id", &self.cfg.client_id)
                .append_pair("redirect_uri", redirect_uri)
                .append_pair("scope", &self.cfg.scopes.join(" "))
                .append_pair("state", &f.state)
                .append_pair("nonce", &f.nonce)
                .append_pair("code_challenge", &challenge(&f.verifier))
                .append_pair("code_challenge_method", "S256");
            if let Some(h) = screen_hint {
                q.append_pair("screen_hint", h);
            }
        }
        Ok((u.into(), f))
    }

    /// Redeems the code and verifies the ID token. Only the verified identity is returned.
    pub async fn exchange(&self, f: &Flow, code: &str) -> Result<Identity, OidcError> {
        let p = self.provider().await?;
        #[derive(Deserialize)]
        struct Tok {
            id_token: Option<String>,
        }
        let form = [
            ("grant_type", "authorization_code"),
            ("code", code),
            ("redirect_uri", f.redirect_uri.as_str()),
            ("client_id", self.cfg.client_id.as_str()),
            ("client_secret", self.cfg.client_secret.as_str()),
            ("code_verifier", f.verifier.as_str()),
        ];
        let res = self
            .http
            .post(&p.meta.token_endpoint)
            .timeout(Duration::from_secs(15))
            .form(&form)
            .send()
            .await
            .map_err(|e| OidcError::Exchange(e.without_url().to_string()))?;
        if !res.status().is_success() {
            return Err(OidcError::Exchange(format!(
                "HTTP {}",
                res.status().as_u16()
            )));
        }
        let tok: Tok = res
            .json()
            .await
            .map_err(|e| OidcError::Exchange(e.without_url().to_string()))?;
        let raw = tok
            .id_token
            .filter(|t| !t.is_empty())
            .ok_or_else(|| OidcError::InvalidToken("no id_token in token response".into()))?;
        self.verify(&p, &raw, &f.nonce)
    }

    fn verify(&self, p: &Provider, raw: &str, nonce: &str) -> Result<Identity, OidcError> {
        let bad = |m: &str| OidcError::InvalidToken(m.to_string());
        let header = decode_header(raw).map_err(|e| bad(&e.to_string()))?;
        if !matches!(
            header.alg,
            Algorithm::RS256
                | Algorithm::RS384
                | Algorithm::RS512
                | Algorithm::ES256
                | Algorithm::ES384
                | Algorithm::PS256
        ) {
            return Err(bad("unsupported signing algorithm"));
        }
        let jwk = match &header.kid {
            Some(k) => p.jwks.find(k),
            None => p.jwks.keys.first(),
        }
        .ok_or_else(|| bad("signing key not found"))?;
        let key = DecodingKey::from_jwk(jwk).map_err(|e| bad(&e.to_string()))?;
        let mut v = Validation::new(header.alg);
        v.set_audience(&[&self.cfg.client_id]);
        v.set_issuer(&[p.meta.issuer.as_str()]);
        v.set_required_spec_claims(&["exp", "iss", "aud", "sub"]);
        v.leeway = 60;
        let c = decode::<Claims>(raw, &key, &v)
            .map_err(|e| bad(&e.to_string()))?
            .claims;
        if c.nonce.is_empty() || c.nonce != nonce {
            return Err(bad("nonce mismatch"));
        }
        let mut name = c.name.trim().to_string();
        if name.is_empty() || name == c.email {
            name = if c.nickname.trim().is_empty() {
                name
            } else {
                c.nickname.trim().to_string()
            };
        }
        let mut id = Identity {
            issuer: c.iss,
            subject: c.sub,
            email: c.email,
            email_verified: c.email_verified,
            name,
            picture: c.picture.trim().into(),
        };
        id.normalize().map_err(bad)?;
        Ok(id)
    }

    /// Auth0 logout URL that clears the provider session and returns to `return_to`.
    pub fn logout_url(&self, return_to: &str) -> String {
        match url::Url::parse(&self.cfg.issuer).and_then(|u| u.join("v2/logout")) {
            Ok(mut u) => {
                u.query_pairs_mut()
                    .append_pair("client_id", &self.cfg.client_id)
                    .append_pair("returnTo", return_to);
                u.into()
            }
            Err(_) => return_to.into(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pkce_challenge_matches_rfc7636_example() {
        assert_eq!(
            challenge("dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk"),
            "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM"
        );
    }

    #[test]
    fn logout_url_has_client_and_return() {
        let o = Oidc::new(
            OidcConfig {
                issuer: "https://t.auth0.com/".into(),
                client_id: "cid".into(),
                client_secret: "s".into(),
                scopes: vec![],
            },
            reqwest::Client::new(),
        );
        assert_eq!(
            o.logout_url("https://app/?m=signed_out"),
            "https://t.auth0.com/v2/logout?client_id=cid&returnTo=https%3A%2F%2Fapp%2F%3Fm%3Dsigned_out"
        );
    }
}
