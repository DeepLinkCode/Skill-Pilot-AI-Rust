//! The Learning Library: curated, link-checked references per skill (seeds/resources.json) and
//! per-milestone study guides. A guide is written by the LLM from the milestone's facts and the
//! curated links (it may cite only those), and falls back to a deterministic, labelled guide.

use std::collections::{BTreeMap, HashMap};
use std::sync::{Arc, LazyLock};
use std::time::Duration;

use chrono::{DateTime, Utc};
use regex::Regex;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use sqlx::{PgPool, Row, types::Json};

use crate::apperr::{AppError, AppResult};
use crate::assignments::{ProviderFor, strip_fence};
use crate::llm::{self, Kind, LlmError, Message, Request, Role};
use crate::roadmap::{self, Step};
use crate::skills::Graph;

pub const KINDS: [&str; 6] = [
    "docs",
    "tutorial",
    "course",
    "practice",
    "reference",
    "article",
];
pub const SOURCE_LLM: &str = "llm";
pub const SOURCE_CURATED: &str = "curated";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Resource {
    pub title: String,
    pub url: String,
    pub kind: String,
    pub note: String,
}

/// Skill ID → curated resources. Immutable after `parse`.
#[derive(Debug, Default)]
pub struct Catalog {
    by_skill: HashMap<i32, Vec<Resource>>,
}

impl Catalog {
    /// Validates the file against the taxonomy: known skills, absolute https URLs without
    /// credentials, known kinds, non-empty titles.
    pub fn parse(data: &str, g: &Graph) -> anyhow::Result<Catalog> {
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct File {
            #[allow(dead_code)]
            about: String,
            skills: BTreeMap<String, Vec<Resource>>,
        }
        let f: File = serde_json::from_str(data).map_err(|e| anyhow::anyhow!("library: {e}"))?;
        let mut c = Catalog::default();
        let mut problems = Vec::new();
        for (name, list) in f.skills {
            let Some(skill) = g.by_name(&name) else {
                problems.push(format!("unknown skill {name:?}"));
                continue;
            };
            for r in list {
                let ok_url = url::Url::parse(&r.url)
                    .map(|u| {
                        u.scheme() == "https"
                            && u.host().is_some()
                            && u.username().is_empty()
                            && u.password().is_none()
                    })
                    .unwrap_or(false);
                if r.title.trim().is_empty() {
                    problems.push(format!("{name}: empty title"));
                } else if !ok_url {
                    problems.push(format!("{name}: {:?} must be an absolute https URL", r.url));
                } else if !KINDS.contains(&r.kind.as_str()) {
                    problems.push(format!("{name}: unknown kind {:?}", r.kind));
                } else {
                    c.by_skill.entry(skill.id).or_default().push(r);
                }
            }
        }
        if !problems.is_empty() {
            problems.sort();
            anyhow::bail!("library: {}", problems.join("; "));
        }
        for v in c.by_skill.values_mut() {
            v.sort_by_key(|r| KINDS.iter().position(|k| *k == r.kind));
        }
        Ok(c)
    }

    /// Resources for `skill_id`, else for its taxonomy category; the second value names that
    /// category when the fallback was used.
    pub fn for_skill(&self, g: &Graph, skill_id: i32) -> (Vec<Resource>, String) {
        if let Some(l) = self.by_skill.get(&skill_id).filter(|l| !l.is_empty()) {
            return (l.clone(), String::new());
        }
        let cat = g.category(skill_id);
        match self.by_skill.get(&cat) {
            Some(l) if cat != skill_id && !l.is_empty() => (l.clone(), g.name(cat)),
            _ => (vec![], String::new()),
        }
    }

    pub fn skills(&self) -> usize {
        self.by_skill.len()
    }

    pub fn links(&self) -> usize {
        self.by_skill.values().map(Vec::len).sum()
    }
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Guide {
    pub overview: String,
    pub concepts: Vec<String>,
    pub plan: Vec<String>,
    pub pitfalls: Vec<String>,
    pub practice: String,
    pub resources: Vec<Resource>,
    pub source: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub model: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub notice: String,
    #[serde(default)]
    pub created_at: Option<DateTime<Utc>>,
}

/// Identifies a guide by what it is about, so a replan that keeps the milestone keeps its guide.
fn cache_key(st: &Step) -> String {
    let s = format!(
        "v1|{}|{}|{}|{}|{}",
        st.skill_id, st.from_level.0, st.target_level.0, st.assignment.title, st.assignment.brief
    );
    hex::encode(Sha256::digest(s.as_bytes()))
}

const GUIDE_PROMPT: &str = "You are SkillPilot's study-guide writer. Write a concise study guide for ONE milestone of a developer's roadmap.
Use ONLY the facts given (skill, levels, objectives, assignment) and cite ONLY the numbered references provided, by number.
Reply with ONLY a JSON object of this exact shape:
{\"overview\": <string, at most 400 chars>, \"concepts\": [<string>], \"plan\": [<string>], \"pitfalls\": [<string>], \"practice\": <string, at most 400 chars>, \"references\": [<integer reference number>]}
concepts: 3-6 key ideas to understand. plan: 3-6 ordered study steps; mention a reference as [n] where it helps. pitfalls: 2-4 common mistakes.
practice: one small exercise that leads into the milestone assignment. references: the reference numbers worth reading, best first.
Each list item at most 200 characters. Do not invent links, versions, statistics or facts about the learner.";

static CITE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\[(\d{1,2})\]").expect("valid regex"));

fn clip(s: &str, n: usize) -> String {
    let s = s.trim();
    if s.chars().count() > n {
        s.chars().take(n - 1).collect::<String>() + "…"
    } else {
        s.to_string()
    }
}

fn clean(xs: Vec<String>, n: usize) -> Vec<String> {
    xs.into_iter()
        .map(|x| clip(&x, 200))
        .filter(|x| !x.is_empty())
        .take(n)
        .collect()
}

/// Validates a model's guide. Unknown fields are ignored, empty sections rejected, and citations
/// outside the curated list removed, so a guide can only ever link to vetted URLs.
pub fn parse_llm_guide(raw: &str, res: &[Resource]) -> Result<Guide, String> {
    #[derive(Deserialize)]
    struct W {
        #[serde(default)]
        overview: String,
        #[serde(default)]
        concepts: Vec<String>,
        #[serde(default)]
        plan: Vec<String>,
        #[serde(default)]
        pitfalls: Vec<String>,
        #[serde(default)]
        practice: String,
        #[serde(default)]
        references: Vec<i64>,
    }
    let w: W = serde_json::from_str(strip_fence(raw))
        .map_err(|e| format!("guide is not valid JSON: {e}"))?;
    let cite = |s: String| -> String {
        CITE.replace_all(&s, |c: &regex::Captures| {
            let n: usize = c[1].parse().unwrap_or(0);
            if (1..=res.len()).contains(&n) {
                format!("({})", res[n - 1].title)
            } else {
                String::new()
            }
        })
        .into_owned()
    };
    let mut g = Guide {
        overview: cite(clip(&w.overview, 400)),
        practice: cite(clip(&w.practice, 400)),
        concepts: clean(w.concepts, 6).into_iter().map(cite).collect(),
        plan: clean(w.plan, 6).into_iter().map(cite).collect(),
        pitfalls: clean(w.pitfalls, 4).into_iter().map(cite).collect(),
        source: SOURCE_LLM.into(),
        ..Default::default()
    };
    if g.overview.is_empty() || g.concepts.is_empty() || g.plan.is_empty() {
        return Err("guide is missing its overview, concepts or plan".into());
    }
    let mut seen = std::collections::HashSet::new();
    for n in w.references {
        if n >= 1 && (n as usize) <= res.len() && seen.insert(n) {
            g.resources.push(res[n as usize - 1].clone());
        }
    }
    if g.resources.is_empty() {
        g.resources = res.to_vec();
    }
    Ok(g)
}

/// A guide built without AI from the milestone and its curated references.
pub fn fallback(st: &Step, res: &[Resource]) -> Guide {
    let mut g = Guide {
        source: SOURCE_CURATED.into(),
        resources: res.to_vec(),
        overview: format!(
            "Take {} from {} to {} (about {} hours). {}",
            st.skill_name, st.from_level, st.target_level, st.estimated_hours, st.description
        ),
        concepts: st.objectives.clone(),
        ..Default::default()
    };
    let first = |kind: &str| res.iter().find(|r| r.kind == kind);
    for (kind, fmt) in [
        ("tutorial", "Work through {} to get hands-on quickly."),
        ("course", "Follow {} for a structured path."),
        ("docs", "Read {} for the concepts behind what you built."),
        ("practice", "Drill with {} until the basics feel automatic."),
        ("reference", "Keep {} open as a reference while you build."),
        ("article", "Read {} for patterns and trade-offs."),
    ] {
        if let Some(r) = first(kind) {
            g.plan.push(fmt.replace("{}", &r.title));
        }
    }
    if !st.assignment.title.is_empty() {
        g.plan.push(format!(
            "Build the milestone assignment: {}.",
            st.assignment.title
        ));
        g.practice = st.assignment.brief.clone();
    }
    g.pitfalls = st
        .assignment
        .rubric
        .iter()
        .take(4)
        .map(|c| format!("Reviewers check: {}", c.description))
        .collect();
    g
}

#[derive(Clone)]
pub struct Guides {
    pool: PgPool,
    catalog: Arc<Catalog>,
    graph: Arc<Graph>,
    provider: ProviderFor,
    timeout: Duration,
}

impl Guides {
    pub fn new(
        pool: PgPool,
        catalog: Arc<Catalog>,
        graph: Arc<Graph>,
        provider: ProviderFor,
        timeout: Duration,
    ) -> Self {
        Self {
            pool,
            catalog,
            graph,
            provider,
            timeout,
        }
    }

    pub fn catalog(&self) -> &Arc<Catalog> {
        &self.catalog
    }

    /// The stored guide for a step, if any.
    pub async fn cached(&self, user_id: i64, st: &Step) -> AppResult<Option<Guide>> {
        let r = sqlx::query(
            "SELECT guide, created_at FROM study_guides WHERE user_id = $1 AND cache_key = $2",
        )
        .bind(user_id)
        .bind(cache_key(st))
        .fetch_optional(&self.pool)
        .await?;
        Ok(r.map(|r| {
            let Json(mut g): Json<Guide> = r.get(0);
            g.created_at = Some(r.get(1));
            g
        }))
    }

    /// Writes (or rewrites, when `refresh`) the guide for a step of the active roadmap.
    pub async fn generate(
        &self,
        user_id: i64,
        step_id: i64,
        roadmaps: &roadmap::Service,
        refresh: bool,
    ) -> AppResult<Guide> {
        let p = roadmaps.active(user_id).await?;
        let st = p.step(step_id).ok_or(AppError::NotFound)?.clone();
        if !refresh {
            if let Some(g) = self.cached(user_id, &st).await? {
                return Ok(g);
            }
        }
        let (res, _) = self.catalog.for_skill(&self.graph, st.skill_id);
        let mut g = match self.with_llm(user_id, &st, &res).await {
            Ok(g) => g,
            Err(e) => {
                tracing::warn!(
                    user = user_id,
                    kind = e.kind.as_str(),
                    "library: guide fell back"
                );
                let mut g = fallback(&st, &res);
                g.notice = format!(
                    "{} This guide was assembled by SkillPilot from the curated references (no AI).",
                    llm::user_message(Some(e.kind))
                );
                g
            }
        };
        g.created_at = Some(Utc::now());
        sqlx::query(
            "INSERT INTO study_guides (user_id, cache_key, skill_id, guide, source) VALUES ($1, $2, $3, $4, $5)
             ON CONFLICT (user_id, cache_key) DO UPDATE SET guide = EXCLUDED.guide, source = EXCLUDED.source, created_at = now()",
        )
        .bind(user_id)
        .bind(cache_key(&st))
        .bind(st.skill_id)
        .bind(Json(&g))
        .bind(&g.source)
        .execute(&self.pool)
        .await?;
        Ok(g)
    }

    async fn with_llm(&self, user_id: i64, st: &Step, res: &[Resource]) -> Result<Guide, LlmError> {
        let p = (self.provider)(user_id).await;
        if p.disabled() {
            return Err(LlmError::new(Kind::Disabled, "no provider configured"));
        }
        let refs: String = res
            .iter()
            .enumerate()
            .map(|(i, r)| format!("[{}] {} ({}): {}\n", i + 1, r.title, r.kind, r.note))
            .collect();
        let user = format!(
            "Skill: {}, from {} to {}, about {} hours.\nMilestone: {}\n{}\nObjectives:\n- {}\nAssignment: {}. {}\nReferences:\n{}",
            st.skill_name,
            st.from_level,
            st.target_level,
            st.estimated_hours,
            st.title,
            st.description,
            st.objectives.join("\n- "),
            st.assignment.title,
            st.assignment.brief,
            refs
        );
        let req = Request {
            messages: vec![
                Message::new(Role::System, GUIDE_PROMPT),
                Message::new(Role::User, user),
            ],
            json: true,
            temperature: 0.3,
            // Thinking models spend part of the budget before the JSON.
            max_tokens: 4000,
            ..Default::default()
        };
        let resp = tokio::time::timeout(self.timeout, p.generate(req))
            .await
            .map_err(|_| LlmError::new(Kind::Timeout, "guide timed out"))??;
        let mut g = parse_llm_guide(&resp.content, res)
            .map_err(|e| LlmError::new(Kind::InvalidOutput, e))?;
        let m = if resp.model.is_empty() {
            p.name()
        } else {
            resp.model
        };
        g.model = m.trim_start_matches("openai-compatible/").to_string();
        Ok(g)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn graph() -> Graph {
        crate::skills::parse(
            include_str!("../skills.json"),
            include_str!("../seeds/taxonomy.json"),
        )
        .unwrap()
    }

    #[test]
    fn embedded_catalog_is_valid_and_falls_back_to_category() {
        let g = graph();
        let c = Catalog::parse(include_str!("../seeds/resources.json"), &g).unwrap();
        assert!(c.skills() >= 25 && c.links() >= 70);
        let (go, _) = c.for_skill(&g, 52);
        assert!(!go.is_empty());
        assert_eq!(go[0].kind, "docs");
    }

    #[test]
    fn rejects_bad_urls_and_unknown_skills() {
        let g = graph();
        let bad = r#"{"about":"","skills":{"Golang":[{"title":"x","url":"http://insecure","kind":"docs","note":""}],"Nope":[]}}"#;
        let e = Catalog::parse(bad, &g).unwrap_err().to_string();
        assert!(e.contains("https") && e.contains("unknown skill"));
    }

    #[test]
    fn guide_citations_only_resolve_to_curated_links() {
        let res = vec![Resource {
            title: "Tour".into(),
            url: "https://go.dev/tour".into(),
            kind: "tutorial".into(),
            note: String::new(),
        }];
        let g = parse_llm_guide(r#"{"overview":"o [1] [7]","concepts":["c"],"plan":["read [1]"],"pitfalls":[],"practice":"p","references":[1,9,1]}"#, &res).unwrap();
        assert_eq!(g.overview, "o (Tour) ");
        assert_eq!(g.plan, ["read (Tour)"]);
        assert_eq!(g.resources.len(), 1);
        assert!(parse_llm_guide(r#"{"overview":"","concepts":[],"plan":[]}"#, &res).is_err());
    }
}
