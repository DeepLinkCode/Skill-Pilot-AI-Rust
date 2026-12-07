//! Finds taxonomy skills in pasted text: a CV or profile summary, a go.mod or a package.json.
//! Matching is deterministic (taxonomy names, curated aliases, known module paths). A level is
//! suggested only from an explicit "N years" phrase near the skill, otherwise Basic. Nothing is
//! saved here: the user reviews every row.

use std::collections::{BTreeMap, HashMap};
use std::sync::LazyLock;

use regex::Regex;
use serde::Deserialize;

use crate::skills::{Graph, Level};

pub const MAX_INPUT: usize = 20000;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Text,
    GoMod,
    PackageJson,
}

impl Kind {
    pub fn as_str(self) -> &'static str {
        match self {
            Kind::Text => "text",
            Kind::GoMod => "go.mod",
            Kind::PackageJson => "package.json",
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Match {
    pub skill_id: i32,
    pub name: String,
    pub level: Level,
    pub years: f64,
    pub evidence: String,
    /// Level comes from an explicit years phrase.
    pub from_years: bool,
}

#[derive(Debug, Clone)]
pub struct Detection {
    pub kind: Kind,
    pub matches: Vec<Match>,
}

const ALIASES: &[(&str, &str)] = &[
    ("golang", "Golang"),
    ("go", "Golang"),
    ("postgres", "PostgreSQL"),
    ("psql", "PostgreSQL"),
    ("k8s", "Kubernetes"),
    ("react", "React.js"),
    ("reactjs", "React.js"),
    ("node", "Node.js"),
    ("nodejs", "Node.js"),
    ("vue", "Vue.js"),
    ("vuejs", "Vue.js"),
    ("nextjs", "Next.js"),
    ("express", "Express.js"),
    ("nestjs", "Nest.js"),
    ("ts", "TypeScript"),
    ("csharp", "C#"),
    ("dotnet", ".NET"),
    ("asp.net", ".NET"),
    ("gcp", "Google Cloud"),
    ("power bi", "Microsoft Power BI"),
    ("gitlab ci", "GitLab"),
    ("rest", "REST API"),
    ("restful", "REST API"),
    ("openai", "OpenAI API"),
    ("retrieval-augmented generation", "RAG"),
    ("spring", "Spring Boot"),
    ("tailwindcss", "Tailwind"),
    ("sql server", "MSSQL"),
    ("goroutines", "Go Concurrency"),
    ("function calling", "LLM Tool Calling"),
    ("tool calling", "LLM Tool Calling"),
    ("ai agents", "Agent Orchestration"),
];

const GO_MODULES: &[(&str, &str)] = &[
    ("github.com/jackc/pgx", "PostgreSQL"),
    ("github.com/lib/pq", "PostgreSQL"),
    ("gorm.io/gorm", "SQL"),
    ("github.com/go-chi/chi", "Go Web Services"),
    ("github.com/gin-gonic/gin", "Go Web Services"),
    ("github.com/labstack/echo", "Go Web Services"),
    ("github.com/gofiber/fiber", "Go Web Services"),
    ("github.com/gorilla/mux", "Go Web Services"),
    ("github.com/stretchr/testify", "Go Testing"),
    ("golang.org/x/sync", "Go Concurrency"),
    ("github.com/redis/go-redis", "Redis"),
    ("github.com/go-redis/redis", "Redis"),
    ("go.mongodb.org/mongo-driver", "MongoDB"),
    ("github.com/aws/aws-sdk-go", "AWS"),
    ("github.com/sashabaranov/go-openai", "OpenAI API"),
    ("github.com/openai/openai-go", "OpenAI API"),
    ("github.com/tmc/langchaingo", "LangChain"),
    ("github.com/99designs/gqlgen", "GraphQL"),
    ("github.com/graphql-go/graphql", "GraphQL"),
    ("github.com/rabbitmq/amqp091-go", "RabbitMQ"),
    ("github.com/golang-jwt/jwt", "JWT"),
    ("k8s.io/client-go", "Kubernetes"),
];

const NPM_PACKAGES: &[(&str, &str)] = &[
    ("react", "React.js"),
    ("react-native", "React Native"),
    ("next", "Next.js"),
    ("vue", "Vue.js"),
    ("@angular/core", "Angular"),
    ("express", "Express.js"),
    ("@nestjs/core", "Nest.js"),
    ("typescript", "TypeScript"),
    ("jest", "Jest"),
    ("cypress", "Cypress"),
    ("@playwright/test", "Playwright"),
    ("tailwindcss", "Tailwind"),
    ("vite", "Vite"),
    ("jquery", "jQuery"),
    ("graphql", "GraphQL"),
    ("mongoose", "MongoDB"),
    ("mongodb", "MongoDB"),
    ("pg", "PostgreSQL"),
    ("mysql2", "MySQL"),
    ("redis", "Redis"),
    ("ioredis", "Redis"),
    ("openai", "OpenAI API"),
    ("langchain", "LangChain"),
    ("@langchain/core", "LangChain"),
    ("bootstrap", "Bootstrap"),
    ("firebase", "Firebase"),
    ("jsonwebtoken", "JWT"),
    ("amqplib", "RabbitMQ"),
    ("selenium-webdriver", "Selenium"),
    ("htmx.org", "HTMX"),
];

static YEARS: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)(\d{1,2}(?:\.\d)?)\+?\s*(?:years?|yrs?)\b").expect("regex"));
static CLAUSE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"[.;!?]\s+|[\n;•|]").expect("regex"));

/// Maps stated experience to a starting proficiency the user can adjust.
pub fn level_for_years(y: f64) -> Level {
    match y {
        y if y < 1.0 => Level::BEGINNER,
        y if y < 3.0 => Level::BASIC,
        y if y < 5.0 => Level::INTERMEDIATE,
        y if y < 8.0 => Level::ADVANCED,
        _ => Level::EXPERT,
    }
}

/// Immutable and safe to share.
pub struct Matcher {
    by_name: HashMap<String, (i32, String)>,
    /// Longest first, so "Go Testing" wins over "Go".
    terms: Vec<(String, String)>,
}

impl Matcher {
    pub fn new(g: &Graph) -> Self {
        let mut by_name = HashMap::new();
        let mut terms = Vec::new();
        for s in g.all() {
            let k = s.name.to_lowercase();
            by_name.insert(k.clone(), (s.id, s.name.clone()));
            terms.push((k, s.name.clone()));
        }
        for (k, v) in ALIASES {
            if by_name.contains_key(&v.to_lowercase()) && !by_name.contains_key(*k) {
                terms.push((k.to_string(), v.to_string()));
            }
        }
        terms.sort_by(|a, b| b.0.len().cmp(&a.0.len()).then(a.0.cmp(&b.0)));
        Self { by_name, terms }
    }

    /// Unrecognised input yields no matches, never an error.
    pub fn detect(&self, text: &str) -> Detection {
        let text = if text.len() > MAX_INPUT {
            let mut end = MAX_INPUT;
            while !text.is_char_boundary(end) {
                end -= 1;
            }
            &text[..end]
        } else {
            text
        };
        let mut found: BTreeMap<i32, Match> = BTreeMap::new();
        let trimmed = text.trim();
        let kind = if trimmed.starts_with("module ") || text.contains("\nrequire") {
            self.add(&mut found, "Golang", "go.mod", 0.0, false);
            for line in text.lines() {
                let l = line.trim().trim_start_matches("require ").trim();
                let Some(path) = l.split_whitespace().next() else {
                    continue;
                };
                for (prefix, skill) in GO_MODULES {
                    if path.starts_with(prefix) {
                        self.add(&mut found, skill, path, 0.0, false);
                    }
                }
            }
            Kind::GoMod
        } else if trimmed.starts_with('{') && self.package_json(trimmed, &mut found) {
            Kind::PackageJson
        } else {
            self.prose(text, &mut found);
            Kind::Text
        };
        let mut matches: Vec<Match> = found.into_values().collect();
        matches.sort_by(|a, b| b.level.cmp(&a.level).then(a.name.cmp(&b.name)));
        Detection { kind, matches }
    }

    fn add(
        &self,
        found: &mut BTreeMap<i32, Match>,
        name: &str,
        evidence: &str,
        years: f64,
        from_years: bool,
    ) {
        let Some((id, canonical)) = self.by_name.get(&name.to_lowercase()) else {
            return;
        };
        let level = if from_years {
            level_for_years(years)
        } else {
            Level::BASIC
        };
        match found.get_mut(id) {
            Some(cur) => {
                if from_years && (!cur.from_years || years > cur.years) {
                    *cur = Match {
                        level,
                        years,
                        evidence: evidence.into(),
                        from_years: true,
                        ..cur.clone()
                    };
                }
            }
            None => {
                found.insert(
                    *id,
                    Match {
                        skill_id: *id,
                        name: canonical.clone(),
                        level,
                        years,
                        evidence: evidence.into(),
                        from_years,
                    },
                );
            }
        }
    }

    fn package_json(&self, text: &str, found: &mut BTreeMap<i32, Match>) -> bool {
        #[derive(Deserialize)]
        struct Pkg {
            #[serde(default)]
            dependencies: HashMap<String, serde_json::Value>,
            #[serde(default, rename = "devDependencies")]
            dev: HashMap<String, serde_json::Value>,
        }
        let Ok(p) = serde_json::from_str::<Pkg>(text) else {
            return false;
        };
        if p.dependencies.is_empty() && p.dev.is_empty() {
            return false;
        }
        self.add(found, "Node.js", "package.json", 0.0, false);
        self.add(found, "JavaScript", "package.json", 0.0, false);
        for name in p.dependencies.keys().chain(p.dev.keys()) {
            if let Some((_, skill)) = NPM_PACKAGES.iter().find(|(n, _)| n == name) {
                self.add(found, skill, name, 0.0, false);
            }
        }
        true
    }

    /// Clause by clause; a "N years" phrase applies to skills in the same clause, nearest wins.
    fn prose(&self, text: &str, found: &mut BTreeMap<i32, Match>) {
        for clause in CLAUSE.split(text) {
            let years: Vec<(usize, f64)> = YEARS
                .captures_iter(clause)
                .filter_map(|c| {
                    Some((
                        c.get(0)?.start(),
                        c[1].parse::<f64>().ok().filter(|v| *v <= 60.0)?,
                    ))
                })
                .collect();
            for (skill, pos) in self.find(clause) {
                let best = years
                    .iter()
                    .min_by_key(|(p, _)| p.abs_diff(pos))
                    .map(|(_, y)| *y);
                self.add(
                    found,
                    &skill,
                    &excerpt(clause, pos),
                    best.unwrap_or(0.0),
                    best.is_some(),
                );
            }
        }
    }

    /// Terms in `clause` on word boundaries, without overlaps.
    fn find(&self, clause: &str) -> Vec<(String, usize)> {
        let lower = clause.to_lowercase();
        if lower.len() != clause.len() {
            // Non-ASCII case folding changed byte offsets; match on the ASCII-lowered text instead.
            return self.find_in(&clause.to_ascii_lowercase(), clause);
        }
        self.find_in(&lower, clause)
    }

    fn find_in(&self, lower: &str, clause: &str) -> Vec<(String, usize)> {
        let bytes = lower.as_bytes();
        let mut covered = vec![false; bytes.len()];
        let mut out = Vec::new();
        for (key, skill) in &self.terms {
            let mut i = 0;
            while let Some(j) = lower[i..].find(key.as_str()) {
                let (start, end) = (i + j, i + j + key.len());
                i = end;
                if !boundary(bytes, start, end) || covered[start..end].iter().any(|c| *c) {
                    continue;
                }
                // "go" is an English verb: accept it only capitalised ("Go").
                if key == "go" && clause.get(start..end) != Some("Go") {
                    continue;
                }
                covered[start..end].iter_mut().for_each(|c| *c = true);
                out.push((skill.clone(), start));
                if i >= lower.len() {
                    break;
                }
            }
        }
        out
    }
}

fn boundary(s: &[u8], start: usize, end: usize) -> bool {
    let word = |b: u8| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_';
    if start > 0 && (word(s[start - 1]) || s[start - 1] == b'.') {
        return false;
    }
    end >= s.len() || !(word(s[end]) || s[end] == b'#' || s[end] == b'+')
}

fn excerpt(clause: &str, pos: usize) -> String {
    let c = clause.trim();
    if c.len() <= 90 {
        return c.into();
    }
    let mut start = pos.saturating_sub(40).min(clause.len());
    while !clause.is_char_boundary(start) {
        start -= 1;
    }
    let mut end = (start + 90).min(clause.len());
    while !clause.is_char_boundary(end) {
        end += 1;
    }
    format!("…{}…", clause[start..end].trim())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn m() -> Matcher {
        Matcher::new(
            &crate::skills::parse(
                include_str!("../skills.json"),
                include_str!("../seeds/taxonomy.json"),
            )
            .unwrap(),
        )
    }

    #[test]
    fn prose_uses_nearest_years_in_same_clause() {
        let d = m()
            .detect("6 years building Go services with PostgreSQL; some Docker. I go to meetups.");
        assert_eq!(d.kind, Kind::Text);
        let by: HashMap<_, _> = d.matches.iter().map(|x| (x.name.as_str(), x)).collect();
        assert_eq!(by["Golang"].level, Level::ADVANCED);
        assert!(by["Golang"].from_years);
        assert_eq!(by["Docker"].level, Level::BASIC);
        assert!(!by["Docker"].from_years);
    }

    #[test]
    fn go_mod_and_package_json() {
        let d = m().detect("module x\n\ngo 1.22\n\nrequire (\n\tgithub.com/jackc/pgx/v5 v5.0.0\n\tgithub.com/stretchr/testify v1\n)\n");
        assert_eq!(d.kind, Kind::GoMod);
        let names: Vec<_> = d.matches.iter().map(|x| x.name.as_str()).collect();
        assert!(
            names.contains(&"PostgreSQL")
                && names.contains(&"Go Testing")
                && names.contains(&"Golang")
        );
        let p = m().detect(
            r#"{"dependencies":{"react":"^18","htmx.org":"2"},"devDependencies":{"jest":"29"}}"#,
        );
        assert_eq!(p.kind, Kind::PackageJson);
        assert!(p.matches.iter().any(|x| x.name == "HTMX"));
    }

    #[test]
    fn years_to_level() {
        assert_eq!(level_for_years(0.5), Level::BEGINNER);
        assert_eq!(level_for_years(4.0), Level::INTERMEDIATE);
        assert_eq!(level_for_years(12.0), Level::EXPERT);
    }
}
