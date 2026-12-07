//! AI providers and the model chain chosen in Settings, turned into an `llm::Provider`. API keys
//! are encrypted at rest with AES-256-GCM (key from HKDF over the server secret, AAD bound to
//! the row); the plaintext key lives only in memory to call the provider.

use std::sync::Arc;
use std::time::{Duration, Instant};

use aes_gcm::aead::{Aead, KeyInit, Payload};
use aes_gcm::{Aes256Gcm, Nonce};
use hkdf::Hkdf;
use sha2::Sha256;
use sqlx::{PgPool, Row};
use tokio::sync::Mutex;

use crate::apperr::{AppError, AppResult, Validation};
use crate::llm::anthropic::{Anthropic, AnthropicConfig};
use crate::llm::chain::{API_ANTHROPIC, API_OPENAI};
use crate::llm::openai::{OpenAi, OpenAiConfig};
use crate::llm::{
    Chain, DynProvider, Endpoint, Link, LlmError, Message, ModelInfo, Request, Response, Role,
    Tuning, list_models,
};

pub const MAX_CHAIN: usize = 5;

/// Encrypts small secrets. HKDF separates this key from the session-hash use of the same secret.
pub struct Sealer {
    aead: Aes256Gcm,
}

impl Sealer {
    pub fn new(secret: &[u8]) -> anyhow::Result<Self> {
        anyhow::ensure!(
            secret.len() >= 16,
            "aisettings: encryption secret too short"
        );
        let hk = Hkdf::<Sha256>::new(None, secret);
        let mut key = [0u8; 32];
        hk.expand(b"skillpilot ai provider api keys v1", &mut key)
            .map_err(|_| anyhow::anyhow!("hkdf expand"))?;
        Ok(Self {
            aead: Aes256Gcm::new_from_slice(&key).expect("32-byte key"),
        })
    }

    /// nonce ‖ ciphertext; `aad` binds it to its row so a copied ciphertext does not decrypt.
    pub fn seal(&self, plain: &str, aad: &[u8]) -> anyhow::Result<Vec<u8>> {
        let nonce: [u8; 12] = rand::random();
        let ct = self
            .aead
            .encrypt(
                Nonce::from_slice(&nonce),
                Payload {
                    msg: plain.as_bytes(),
                    aad,
                },
            )
            .map_err(|_| anyhow::anyhow!("encrypt"))?;
        Ok([nonce.as_slice(), &ct].concat())
    }

    pub fn open(&self, sealed: &[u8], aad: &[u8]) -> anyhow::Result<String> {
        anyhow::ensure!(sealed.len() > 12, "aisettings: ciphertext too short");
        let (n, ct) = sealed.split_at(12);
        let pt = self
            .aead
            .decrypt(Nonce::from_slice(n), Payload { msg: ct, aad })
            .map_err(|_| {
                anyhow::anyhow!(
                    "aisettings: cannot decrypt API key (was the encryption secret changed?)"
                )
            })?;
        Ok(String::from_utf8(pt)?)
    }
}

pub fn hint(key: &str) -> String {
    if key.chars().count() <= 4 {
        "••••".into()
    } else {
        format!("••••{}", &key[key.len() - 4..])
    }
}

fn aad(id: i64) -> Vec<u8> {
    format!("ai_providers:{id}").into_bytes()
}

/// A provider as shown in Settings: never the key, only its hint.
#[derive(Debug, Clone)]
pub struct ProviderRow {
    pub id: i64,
    pub name: String,
    pub api: String,
    pub base_url: String,
    pub key_hint: String,
    pub has_key: bool,
}

#[derive(Debug, Clone, Default)]
pub struct ChainItem {
    pub position: i16,
    pub provider_id: i64,
    pub provider: String,
    pub model: String,
}

/// What an admin submits. An empty key on update keeps the stored key; `clear_key` removes it.
#[derive(Debug, Clone, Default)]
pub struct ProviderInput {
    pub name: String,
    pub api: String,
    pub base_url: String,
    pub api_key: String,
    pub clear_key: bool,
}

impl ProviderInput {
    /// Production requires https base URLs, except loopback for self-hosted models.
    pub fn validate(&mut self, production: bool) -> AppResult<()> {
        let mut v = Validation::new();
        self.name = self.name.trim().into();
        self.api = self.api.trim().into();
        self.base_url = self.base_url.trim().trim_end_matches('/').into();
        self.api_key = self.api_key.trim().into();
        if self.name.is_empty() || self.name.chars().count() > 60 {
            v.add("name", "between 1 and 60 characters");
        }
        if self.api != API_OPENAI && self.api != API_ANTHROPIC {
            v.add("api", "choose OpenAI-compatible or Anthropic");
        }
        match url::Url::parse(&self.base_url) {
            Ok(u)
                if matches!(u.scheme(), "http" | "https")
                    && u.host().is_some()
                    && u.username().is_empty()
                    && u.query().is_none()
                    && u.fragment().is_none() =>
            {
                let host = u.host_str().unwrap_or("");
                if production
                    && u.scheme() != "https"
                    && !matches!(host, "localhost" | "127.0.0.1" | "[::1]")
                {
                    v.add("base_url", "must use https in production");
                }
            }
            _ => v.add(
                "base_url",
                "an absolute http(s) URL such as https://api.openai.com/v1",
            ),
        }
        if self.api_key.len() > 500 || self.api_key.contains(char::is_whitespace) {
            v.add("api_key", "must be a single token without spaces");
        }
        v.into_result()
    }
}

pub struct Store {
    pool: PgPool,
    sealer: Sealer,
    tuning: Tuning,
    env_default: DynProvider,
    client: reqwest::Client,
    cache: Mutex<Option<(DynProvider, Instant)>>,
}

impl Store {
    pub fn new(
        pool: PgPool,
        secret: &[u8],
        tuning: Tuning,
        env_default: DynProvider,
        client: reqwest::Client,
    ) -> anyhow::Result<Self> {
        Ok(Self {
            pool,
            sealer: Sealer::new(secret)?,
            tuning,
            env_default,
            client,
            cache: Mutex::new(None),
        })
    }

    async fn invalidate(&self) {
        *self.cache.lock().await = None;
    }

    /// Creates (`id == 0`) or updates a provider, encrypting the key.
    pub async fn save_provider(&self, mut id: i64, input: &ProviderInput) -> AppResult<i64> {
        let mut tx = self.pool.begin().await?;
        if id == 0 {
            id = sqlx::query_scalar(
                "INSERT INTO ai_providers (name, api, base_url) VALUES ($1, $2, $3) RETURNING id",
            )
            .bind(&input.name)
            .bind(&input.api)
            .bind(&input.base_url)
            .fetch_one(&mut *tx)
            .await?;
        } else {
            let r = sqlx::query("UPDATE ai_providers SET name = $2, api = $3, base_url = $4, updated_at = now() WHERE id = $1")
                .bind(id)
                .bind(&input.name)
                .bind(&input.api)
                .bind(&input.base_url)
                .execute(&mut *tx)
                .await?;
            if r.rows_affected() == 0 {
                return Err(AppError::NotFound);
            }
        }
        if input.clear_key {
            sqlx::query("UPDATE ai_providers SET key_cipher = NULL, key_hint = '' WHERE id = $1")
                .bind(id)
                .execute(&mut *tx)
                .await?;
        } else if !input.api_key.is_empty() {
            let sealed = self.sealer.seal(&input.api_key, &aad(id))?;
            sqlx::query("UPDATE ai_providers SET key_cipher = $2, key_hint = $3 WHERE id = $1")
                .bind(id)
                .bind(sealed)
                .bind(hint(&input.api_key))
                .execute(&mut *tx)
                .await?;
        }
        tx.commit().await?;
        self.invalidate().await;
        Ok(id)
    }

    pub async fn delete_provider(&self, id: i64) -> AppResult<()> {
        let r = sqlx::query("DELETE FROM ai_providers WHERE id = $1")
            .bind(id)
            .execute(&self.pool)
            .await?;
        self.invalidate().await;
        if r.rows_affected() == 0 {
            Err(AppError::NotFound)
        } else {
            Ok(())
        }
    }

    pub async fn providers(&self) -> AppResult<Vec<ProviderRow>> {
        let rows = sqlx::query("SELECT id, name, api, base_url, key_hint, key_cipher IS NOT NULL FROM ai_providers ORDER BY id").fetch_all(&self.pool).await?;
        Ok(rows
            .iter()
            .map(|r| ProviderRow {
                id: r.get(0),
                name: r.get(1),
                api: r.get(2),
                base_url: r.get(3),
                key_hint: r.get(4),
                has_key: r.get(5),
            })
            .collect())
    }

    pub async fn chain(&self) -> AppResult<Vec<ChainItem>> {
        let rows = sqlx::query("SELECT c.position, c.provider_id, p.name, c.model FROM ai_chain c JOIN ai_providers p ON p.id = c.provider_id ORDER BY c.position")
            .fetch_all(&self.pool)
            .await?;
        Ok(rows
            .iter()
            .map(|r| ChainItem {
                position: r.get(0),
                provider_id: r.get(1),
                provider: r.get(2),
                model: r.get(3),
            })
            .collect())
    }

    /// Replaces the chain; empty slots are skipped and providers must exist.
    pub async fn set_chain(&self, items: &[ChainItem]) -> AppResult<()> {
        let clean: Vec<&ChainItem> = items
            .iter()
            .filter(|i| !i.model.trim().is_empty() && i.provider_id != 0)
            .collect();
        if clean.iter().any(|i| i.model.trim().chars().count() > 200) {
            return Err(AppError::invalid("model", "at most 200 characters"));
        }
        if clean.len() > MAX_CHAIN {
            return Err(AppError::invalid(
                "model",
                format!("at most {MAX_CHAIN} models"),
            ));
        }
        let mut tx = self.pool.begin().await?;
        sqlx::query("DELETE FROM ai_chain")
            .execute(&mut *tx)
            .await?;
        for (i, it) in clean.iter().enumerate() {
            sqlx::query("INSERT INTO ai_chain (position, provider_id, model) VALUES ($1, $2, $3)")
                .bind(i as i16)
                .bind(it.provider_id)
                .bind(it.model.trim())
                .execute(&mut *tx)
                .await
                .map_err(|e| {
                    if crate::apperr::is_fk_violation(&e) {
                        AppError::invalid("provider", "unknown provider")
                    } else {
                        e.into()
                    }
                })?;
        }
        tx.commit().await?;
        self.invalidate().await;
        Ok(())
    }

    /// A stored provider with its decrypted key.
    async fn endpoint(&self, id: i64) -> AppResult<(Endpoint, String)> {
        let r =
            sqlx::query("SELECT name, api, base_url, key_cipher FROM ai_providers WHERE id = $1")
                .bind(id)
                .fetch_optional(&self.pool)
                .await?
                .ok_or(AppError::NotFound)?;
        let sealed: Option<Vec<u8>> = r.get(3);
        let api_key = match sealed {
            Some(s) => self.sealer.open(&s, &aad(id))?,
            None => String::new(),
        };
        Ok((
            Endpoint {
                api: r.get(1),
                base_url: r.get(2),
                api_key,
            },
            r.get(0),
        ))
    }

    pub async fn models(&self, provider_id: i64) -> Result<Vec<ModelInfo>, ModelsError> {
        let (ep, _) = self.endpoint(provider_id).await.map_err(ModelsError::App)?;
        list_models(&self.client, &ep)
            .await
            .map_err(ModelsError::Llm)
    }

    /// A tiny request to one model of a stored provider.
    pub async fn test(
        &self,
        provider_id: i64,
        model: &str,
    ) -> Result<(Response, Duration), ModelsError> {
        let (ep, _) = self.endpoint(provider_id).await.map_err(ModelsError::App)?;
        let p = self.build(
            &ep,
            model,
            Tuning {
                timeout: Duration::from_secs(30),
                max_retries: 0,
                ..Tuning::default()
            },
        );
        let start = Instant::now();
        let r = p
            .generate(Request {
                max_tokens: 200,
                messages: vec![Message::new(Role::User, "Reply with the single word OK.")],
                ..Default::default()
            })
            .await;
        r.map(|r| (r, start.elapsed())).map_err(ModelsError::Llm)
    }

    fn build(&self, ep: &Endpoint, model: &str, tuning: Tuning) -> DynProvider {
        if ep.api == API_ANTHROPIC {
            Arc::new(Anthropic::new(
                AnthropicConfig {
                    base_url: ep.base_url.clone(),
                    api_key: ep.api_key.clone(),
                    model: model.into(),
                    tuning,
                },
                self.client.clone(),
            ))
        } else {
            Arc::new(OpenAi::new(
                OpenAiConfig {
                    base_url: ep.base_url.clone(),
                    api_key: ep.api_key.clone(),
                    model: model.into(),
                    fallback_models: vec![],
                    tuning,
                },
                self.client.clone(),
            ))
        }
    }

    /// Whether a chain is stored (otherwise env settings apply).
    pub async fn configured(&self) -> bool {
        sqlx::query_scalar::<_, i64>("SELECT count(*) FROM ai_chain")
            .fetch_one(&self.pool)
            .await
            .map(|n| n > 0)
            .unwrap_or(false)
    }

    /// The live provider: the stored chain, else the env default. Rebuilt at most every 30 s,
    /// or immediately after a change.
    pub async fn current(&self) -> DynProvider {
        let mut c = self.cache.lock().await;
        if let Some((p, at)) = c.as_ref() {
            if at.elapsed() < Duration::from_secs(30) {
                return p.clone();
            }
        }
        let p = match self.load().await {
            Ok(Some(p)) => p,
            Ok(None) => self.env_default.clone(),
            Err(e) => {
                tracing::warn!(err = %e, "aisettings: cannot load the chain; using env default");
                self.env_default.clone()
            }
        };
        *c = Some((p.clone(), Instant::now()));
        p
    }

    async fn load(&self) -> AppResult<Option<DynProvider>> {
        let chain = self.chain().await?;
        if chain.is_empty() {
            return Ok(None);
        }
        let mut links = Vec::new();
        for (i, it) in chain.iter().enumerate() {
            let (ep, name) = self.endpoint(it.provider_id).await?;
            let mut t = self.tuning.clone();
            if i > 0 {
                t.max_retries = t.max_retries.min(1); // fallbacks get one retry so an outage ends within budget
            }
            links.push(Link {
                label: name,
                provider: self.build(&ep, &it.model, t),
            });
        }
        Ok(Some(Arc::new(Chain { links })))
    }
}

#[derive(Debug)]
pub enum ModelsError {
    App(AppError),
    Llm(LlmError),
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn seal_is_bound_to_row_and_secret() {
        let s = Sealer::new(b"0123456789abcdef0123456789abcdef").unwrap();
        let c = s.seal("sk-secret-1234", &aad(1)).unwrap();
        assert_eq!(s.open(&c, &aad(1)).unwrap(), "sk-secret-1234");
        assert!(s.open(&c, &aad(2)).is_err());
        assert!(
            Sealer::new(b"another-secret-of-32-characters!")
                .unwrap()
                .open(&c, &aad(1))
                .is_err()
        );
        assert!(!c.windows(6).any(|w| w == b"secret"));
        assert_eq!(hint("sk-secret-1234"), "••••1234");
        assert!(Sealer::new(b"short").is_err());
    }

    #[test]
    fn provider_input_validation() {
        let mut ok = ProviderInput {
            name: " Omni ".into(),
            api: "openai".into(),
            base_url: "https://x.example/v1/".into(),
            ..Default::default()
        };
        ok.validate(true).unwrap();
        assert_eq!(ok.base_url, "https://x.example/v1");
        let mut local = ProviderInput {
            name: "Ollama".into(),
            api: "openai".into(),
            base_url: "http://localhost:11434/v1".into(),
            ..Default::default()
        };
        local.validate(true).unwrap();
        let mut bad = ProviderInput {
            name: "".into(),
            api: "x".into(),
            base_url: "http://remote/v1".into(),
            api_key: "a b".into(),
            ..Default::default()
        };
        let AppError::Validation(v) = bad.validate(true).unwrap_err() else {
            panic!()
        };
        assert_eq!(v.0.len(), 4);
    }
}
