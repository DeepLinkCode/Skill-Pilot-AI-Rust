//! Wiring: configuration, storage, domain services, the mentor and the per-user provider.

use std::sync::Arc;
use std::time::Duration;

use futures::FutureExt;
use sqlx::PgPool;

use crate::agent::{self, Mentor};
use crate::aisettings;
use crate::apperr::AppResult;
use crate::assignments::{Evaluator, ProviderFor};
use crate::auth::{self, oidc::Oidc, oidc::OidcConfig};
use crate::config::{AuthMode, Config};
use crate::export::Shares;
use crate::goals;
use crate::library::{Catalog, Guides};
use crate::llm::openai::{OpenAi, OpenAiConfig};
use crate::llm::{self, DynProvider, FailureMode, Tuning};
use crate::profile::{self, Input, SkillInput};
use crate::roadmap;
use crate::skillimport::Matcher;
use crate::skills::{self, Graph, Level};

pub const SKILLS_JSON: &str = include_str!("../skills.json");
pub const TAXONOMY_JSON: &str = include_str!("../seeds/taxonomy.json");
pub const GOALS_JSON: &str = include_str!("../seeds/goals.json");
pub const RESOURCES_JSON: &str = include_str!("../seeds/resources.json");

/// The embedded, validated skill graph.
pub fn graph() -> anyhow::Result<Graph> {
    skills::parse(SKILLS_JSON, TAXONOMY_JSON)
}

/// Validates the seeds, imports the taxonomy and goal templates, returns the graph.
pub async fn reference_data(pool: &PgPool) -> anyhow::Result<Arc<Graph>> {
    let g = Arc::new(graph()?);
    skills::import(pool, &g).await?;
    goals::Store::new(pool.clone(), g.clone())
        .seed_templates(GOALS_JSON)
        .await
        .map_err(|e| anyhow::anyhow!("seed goal templates: {e}"))?;
    Ok(g)
}

/// The env-configured LLM (Disabled when none).
pub fn provider_from_config(c: &crate::config::LlmConfig, client: reqwest::Client) -> DynProvider {
    if !c.enabled() {
        return Arc::new(llm::Disabled);
    }
    Arc::new(OpenAi::new(
        OpenAiConfig {
            base_url: c.base_url.clone(),
            api_key: c.api_key.clone(),
            model: c.model.clone(),
            fallback_models: c.fallback_models.clone(),
            tuning: Tuning {
                timeout: c.timeout,
                max_retries: c.max_retries,
                ..Tuning::default()
            },
        },
        client,
    ))
}

/// The synthetic demo developer. All data is fictional.
pub mod demo {
    use super::*;

    pub const GOAL_TEMPLATE: &str = "go-backend";

    pub fn profile() -> Input {
        Input {
            display_name: "Alex Rivera (demo)".into(),
            job_title: "Senior Backend Developer (PHP/Laravel)".into(),
            experience_years: 7.0,
            career_goal: "Move from PHP into Go backend and AI agent engineering.".into(),
            hours_per_week: 8,
            learning_style: "hands-on".into(),
        }
    }

    pub const SKILLS: &[(i32, i16, f64)] = &[
        (1, 4, 7.0),   // PHP
        (4, 4, 5.0),   // Laravel
        (92, 4, 7.0),  // SQL
        (5, 4, 6.0),   // MySQL
        (14, 2, 1.0),  // PostgreSQL
        (7, 3, 5.0),   // JavaScript
        (21, 4, 7.0),  // HTML
        (22, 3, 6.0),  // CSS
        (377, 4, 6.0), // REST API
        (256, 4, 6.0), // JSON
        (233, 4, 7.0), // Git
        (13, 3, 3.0),  // Docker
        (204, 3, 5.0), // Linux
        (52, 1, 0.5),  // Golang
        (559, 2, 0.5), // Prompt Engineering
    ];

    /// A fresh demo profile with skills and an active goal.
    pub async fn create(ps: &profile::Store, gs: &goals::Store) -> AppResult<profile::Profile> {
        let p = ps.create(profile(), true).await?;
        for (id, lvl, years) in SKILLS {
            ps.upsert_skill(
                p.id,
                SkillInput {
                    skill_id: *id,
                    proficiency: Level(*lvl),
                    years: *years,
                },
            )
            .await?;
        }
        gs.activate_template(p.id, GOAL_TEMPLATE).await?;
        ps.get(p.id).await
    }
}

/// Long-lived services.
#[derive(Clone)]
pub struct App {
    pub config: Arc<Config>,
    pub pool: PgPool,
    pub graph: Arc<Graph>,
    pub profiles: profile::Store,
    pub goals: goals::Store,
    pub roadmaps: roadmap::Service,
    pub assignments: Evaluator,
    pub mentor: Arc<Mentor>,
    pub importer: Arc<Matcher>,
    pub library: Guides,
    pub shares: Shares,
    pub auth: auth::Store,
    pub oidc: Option<Arc<Oidc>>,
    pub ai: Arc<aisettings::Store>,
    /// The env provider; used directly when `use_stored_ai` is off (tests inject a scripted one).
    pub provider: DynProvider,
    pub use_stored_ai: bool,
}

impl App {
    pub fn new(
        config: Config,
        pool: PgPool,
        graph: Arc<Graph>,
        base: DynProvider,
        use_stored_ai: bool,
    ) -> anyhow::Result<App> {
        let config = Arc::new(config);
        let client = reqwest::Client::builder()
            .connect_timeout(Duration::from_secs(10))
            .build()?;
        let tuning = Tuning {
            timeout: config.llm.timeout,
            max_retries: config.llm.max_retries,
            ..Tuning::default()
        };
        let ai = Arc::new(aisettings::Store::new(
            pool.clone(),
            &config.settings_key,
            tuning,
            base.clone(),
            client.clone(),
        )?);
        let profiles = profile::Store::new(pool.clone(), graph.clone());
        let goals = goals::Store::new(pool.clone(), graph.clone());
        let roadmaps =
            roadmap::Service::new(pool.clone(), graph.clone(), profiles.clone(), goals.clone());

        let provider_for: ProviderFor = {
            let profiles = profiles.clone();
            let ai = ai.clone();
            let base = base.clone();
            Arc::new(move |uid: i64| {
                let (profiles, ai, base) = (profiles.clone(), ai.clone(), base.clone());
                async move {
                    if let Ok(p) = profiles.get(uid).await {
                        if let Some(sim) =
                            FailureMode::parse(&p.failure_mode).and_then(llm::simulate)
                        {
                            return sim;
                        }
                    }
                    if use_stored_ai {
                        ai.current().await
                    } else {
                        base
                    }
                }
                .boxed()
            })
        };

        let catalog = Arc::new(Catalog::parse(RESOURCES_JSON, &graph)?);
        let timeout = config.llm.timeout * 2;
        let assignments = Evaluator::new(
            pool.clone(),
            roadmaps.clone(),
            provider_for.clone(),
            timeout,
        );
        let library = Guides::new(
            pool.clone(),
            catalog.clone(),
            graph.clone(),
            provider_for.clone(),
            timeout,
        );
        let tools = Arc::new(agent::tools::tools(agent::Domain {
            roadmaps: roadmaps.clone(),
            assignments: assignments.clone(),
            library: Some(catalog),
            graph: graph.clone(),
        }));
        let mentor = Arc::new(Mentor::new(
            pool.clone(),
            tools,
            profiles.clone(),
            goals.clone(),
            roadmaps.clone(),
            provider_for,
            agent::Config {
                max_tool_calls: config.agent_max_tool_calls,
                budget: config.llm.timeout * 3,
                history_turns: 8,
            },
        ));
        let oidc = (config.auth.mode == AuthMode::Auth0).then(|| {
            Arc::new(Oidc::new(
                OidcConfig {
                    issuer: config.auth.issuer_url(),
                    client_id: config.auth.client_id.clone(),
                    client_secret: config.auth.client_secret.clone(),
                    scopes: config.auth.scopes.clone(),
                },
                client.clone(),
            ))
        });
        Ok(App {
            auth: auth::Store::new(pool.clone(), config.session_secret.clone()),
            shares: Shares::new(pool.clone(), config.session_secret.clone()),
            importer: Arc::new(Matcher::new(&graph)),
            config,
            pool,
            graph,
            profiles,
            goals,
            roadmaps,
            assignments,
            mentor,
            library,
            oidc,
            ai,
            provider: base,
            use_stored_ai,
        })
    }

    /// The env LLM configuration without secrets, for Settings.
    pub fn config_summary(&self) -> Vec<(&'static str, String)> {
        let c = &self.config.llm;
        let dash = |s: String| if s.is_empty() { "—".to_string() } else { s };
        vec![
            (
                "Provider",
                if c.enabled() {
                    c.provider.clone()
                } else {
                    "none (deterministic fallback)".into()
                },
            ),
            ("Model", dash(c.model.clone())),
            ("Fallback models", dash(c.fallback_models.join(", "))),
            ("Base URL", dash(c.base_url.clone())),
            ("Timeout", format!("{}s per attempt", c.timeout.as_secs())),
            (
                "Retries",
                format!("{} (transient errors only)", c.max_retries),
            ),
            (
                "Max tool calls / message",
                self.config.agent_max_tool_calls.to_string(),
            ),
        ]
    }

    /// The live chain: the one saved in Settings, else the env one.
    pub async fn live_summary(&self) -> Vec<(&'static str, String)> {
        let mut m = self.config_summary();
        if !self.use_stored_ai {
            return m;
        }
        let Ok(chain) = self.ai.chain().await else {
            return m;
        };
        if chain.is_empty() {
            return m;
        }
        let fb: Vec<String> = chain[1..]
            .iter()
            .map(|c| format!("{} ({})", c.model, c.provider))
            .collect();
        for (k, v) in m.iter_mut() {
            match *k {
                "Provider" => *v = format!("{} (managed in Settings)", chain[0].provider),
                "Model" => *v = chain[0].model.clone(),
                "Fallback models" => {
                    *v = if fb.is_empty() {
                        "—".into()
                    } else {
                        fb.join(", ")
                    }
                }
                "Base URL" => *v = "see AI providers".into(),
                _ => {}
            }
        }
        m
    }

    /// The primary model name shown in the sidebar badge, if any LLM is configured.
    pub async fn primary_model(&self) -> Option<String> {
        if self.use_stored_ai {
            if let Ok(c) = self.ai.chain().await {
                if let Some(first) = c.first() {
                    return Some(first.model.clone());
                }
            }
        }
        self.config
            .llm
            .enabled()
            .then(|| self.config.llm.model.clone())
    }
}
