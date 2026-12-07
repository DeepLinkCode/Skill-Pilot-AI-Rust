//! The skill taxonomy as a validated, deterministic graph.
//!
//! Two relations exist and are kept deliberately distinct:
//! - Parent: the taxonomy category from the official skills.json (PostgreSQL → SQL).
//! - Prerequisite: a curated "learn this first" edge used for ordering roadmaps.

use std::cmp::Ordering;
use std::collections::{BTreeMap, BTreeSet, HashMap, VecDeque};
use std::fmt;

use serde::{Deserialize, Serialize};
use sqlx::PgPool;

/// Proficiency on the 1–5 scale. Zero means "not held".
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default, Serialize, Deserialize,
)]
#[serde(transparent)]
pub struct Level(pub i16);

impl Level {
    pub const NONE: Level = Level(0);
    pub const BEGINNER: Level = Level(1);
    pub const BASIC: Level = Level(2);
    pub const INTERMEDIATE: Level = Level(3);
    pub const ADVANCED: Level = Level(4);
    pub const EXPERT: Level = Level(5);

    /// Whether this is a stored proficiency (1–5).
    pub fn valid(self) -> bool {
        (1..=5).contains(&self.0)
    }

    pub fn all() -> [Level; 5] {
        [
            Self::BEGINNER,
            Self::BASIC,
            Self::INTERMEDIATE,
            Self::ADVANCED,
            Self::EXPERT,
        ]
    }

    pub fn name(self) -> &'static str {
        match self.0 {
            0 => "None",
            1 => "Beginner",
            2 => "Basic",
            3 => "Intermediate",
            4 => "Advanced",
            5 => "Expert",
            _ => "Unknown",
        }
    }
}

impl fmt::Display for Level {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.name())
    }
}

/// Official taxonomy entry or SkillPilot addition.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Source {
    #[default]
    Official,
    Extension,
}

impl Source {
    pub fn as_str(self) -> &'static str {
        match self {
            Source::Official => "official",
            Source::Extension => "extension",
        }
    }
}

/// Lowest ID allowed for application-defined skills.
pub const EXTENSION_ID_FLOOR: i32 = 10000;

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Skill {
    pub id: i32,
    pub name: String,
    pub parent_id: Option<i32>,
    #[serde(skip)]
    pub source: Source,
}

/// Every problem found in seed data.
#[derive(Debug, thiserror::Error)]
#[error("invalid skill graph: {}", .0.join("; "))]
pub struct GraphError(pub Vec<String>);

/// Immutable, validated view of the taxonomy and its prerequisite edges.
#[derive(Debug)]
pub struct Graph {
    by_id: HashMap<i32, Skill>,
    children: HashMap<i32, Vec<i32>>,
    prereqs: HashMap<i32, Vec<i32>>,
    ordered: Vec<Skill>,
}

impl Graph {
    /// Validates skills and prerequisite edges (skill → prerequisites). Rejects duplicate IDs
    /// or names, unknown references, self references and cycles.
    pub fn new(
        all: Vec<Skill>,
        prerequisites: &BTreeMap<i32, Vec<i32>>,
    ) -> Result<Graph, GraphError> {
        let mut problems = Vec::new();
        let mut g = Graph {
            by_id: HashMap::new(),
            children: HashMap::new(),
            prereqs: HashMap::new(),
            ordered: Vec::new(),
        };
        let mut names: HashMap<String, i32> = HashMap::new();
        for mut s in all {
            s.name = s.name.trim().to_string();
            if s.id <= 0 {
                problems.push(format!("skill {:?} has invalid id {}", s.name, s.id));
                continue;
            }
            if s.name.is_empty() {
                problems.push(format!("skill {} has an empty name", s.id));
                continue;
            }
            if g.by_id.contains_key(&s.id) {
                problems.push(format!("duplicate skill id {}", s.id));
                continue;
            }
            let key = s.name.to_lowercase();
            if let Some(other) = names.get(&key) {
                problems.push(format!(
                    "duplicate skill name {:?} (ids {} and {})",
                    s.name, other, s.id
                ));
                continue;
            }
            names.insert(key, s.id);
            if s.source == Source::Extension && s.id < EXTENSION_ID_FLOOR {
                problems.push(format!(
                    "extension skill {} must use an id >= {}",
                    s.id, EXTENSION_ID_FLOOR
                ));
            }
            g.by_id.insert(s.id, s);
        }

        let mut ids: Vec<i32> = g.by_id.keys().copied().collect();
        ids.sort_unstable();
        for id in &ids {
            let s = &g.by_id[id];
            if let Some(p) = s.parent_id {
                if p == s.id {
                    problems.push(format!("skill {} is its own parent", s.id));
                } else if !g.by_id.contains_key(&p) {
                    problems.push(format!("skill {} references unknown parent {}", s.id, p));
                } else {
                    g.children.entry(p).or_default().push(s.id);
                }
            }
        }

        for (skill, reqs) in prerequisites {
            if !g.by_id.contains_key(skill) {
                problems.push(format!("prerequisite edge for unknown skill {skill}"));
                continue;
            }
            let mut seen = BTreeSet::new();
            for r in reqs {
                if r == skill {
                    problems.push(format!("skill {skill} lists itself as prerequisite"));
                } else if !g.by_id.contains_key(r) {
                    problems.push(format!("skill {skill} has unknown prerequisite {r}"));
                } else if seen.insert(*r) {
                    g.prereqs.entry(*skill).or_default().push(*r);
                }
            }
        }

        if problems.is_empty() {
            if let Some(c) = find_cycle(&ids, |id| g.by_id[&id].parent_id.into_iter().collect()) {
                problems.push(format!("parent cycle: {}", g.format_path(&c)));
            }
            if let Some(c) = find_cycle(&ids, |id| g.prereqs.get(&id).cloned().unwrap_or_default())
            {
                problems.push(format!("prerequisite cycle: {}", g.format_path(&c)));
            }
        }
        if !problems.is_empty() {
            problems.sort();
            return Err(GraphError(problems));
        }
        for v in g.children.values_mut() {
            v.sort_unstable();
        }
        for v in g.prereqs.values_mut() {
            v.sort_unstable();
        }
        let mut ordered: Vec<Skill> = g.by_id.values().cloned().collect();
        ordered.sort_by_key(|a| a.name.to_lowercase());
        g.ordered = ordered;
        Ok(g)
    }

    fn format_path(&self, ids: &[i32]) -> String {
        ids.iter()
            .map(|id| format!("{}({})", self.by_id[id].name, id))
            .collect::<Vec<_>>()
            .join(" → ")
    }

    pub fn len(&self) -> usize {
        self.by_id.len()
    }

    pub fn is_empty(&self) -> bool {
        self.by_id.is_empty()
    }

    pub fn get(&self, id: i32) -> Option<&Skill> {
        self.by_id.get(&id)
    }

    pub fn has(&self, id: i32) -> bool {
        self.by_id.contains_key(&id)
    }

    /// Skill name, or a placeholder for unknown IDs.
    pub fn name(&self, id: i32) -> String {
        self.by_id
            .get(&id)
            .map(|s| s.name.clone())
            .unwrap_or_else(|| format!("skill #{id}"))
    }

    /// Every skill sorted by name.
    pub fn all(&self) -> &[Skill] {
        &self.ordered
    }

    pub fn children(&self, id: i32) -> Vec<i32> {
        self.children.get(&id).cloned().unwrap_or_default()
    }

    /// Direct curated prerequisites of `id`.
    pub fn prerequisites(&self, id: i32) -> Vec<i32> {
        self.prereqs.get(&id).cloned().unwrap_or_default()
    }

    /// Taxonomy ancestors from nearest to root.
    pub fn ancestors(&self, id: i32) -> Vec<i32> {
        let mut out = Vec::new();
        let mut cur = self.by_id.get(&id);
        while let Some(p) = cur.and_then(|s| s.parent_id) {
            out.push(p);
            cur = self.by_id.get(&p);
        }
        out
    }

    /// Root taxonomy category (itself when it is a root).
    pub fn category(&self, id: i32) -> i32 {
        self.ancestors(id).last().copied().unwrap_or(id)
    }

    /// All transitive prerequisites of `ids`, excluding `ids` themselves, sorted.
    pub fn prerequisite_closure(&self, ids: &[i32]) -> Vec<i32> {
        let mut seen: BTreeSet<i32> = ids.iter().copied().collect();
        let mut out = Vec::new();
        let mut queue: VecDeque<i32> = ids.iter().copied().collect();
        while let Some(id) = queue.pop_front() {
            for p in self.prereqs.get(&id).into_iter().flatten() {
                if seen.insert(*p) {
                    out.push(*p);
                    queue.push_back(*p);
                }
            }
        }
        out.sort_unstable();
        out
    }

    /// Length of the longest prerequisite chain below `id`.
    pub fn depth(&self, id: i32) -> usize {
        fn go(g: &Graph, n: i32, memo: &mut HashMap<i32, usize>) -> usize {
            if let Some(d) = memo.get(&n) {
                return *d;
            }
            let best = g
                .prereqs
                .get(&n)
                .into_iter()
                .flatten()
                .map(|p| go(g, *p, memo) + 1)
                .max()
                .unwrap_or(0);
            memo.insert(n, best);
            best
        }
        go(self, id, &mut HashMap::new())
    }

    /// Orders `ids` so every prerequisite (restricted to `ids`) precedes its dependants. Ties are
    /// broken by `less`, then by ID, so the output is fully deterministic.
    pub fn topo_order(&self, ids: &[i32], less: impl Fn(i32, i32) -> Ordering) -> Vec<i32> {
        let inset: BTreeSet<i32> = ids.iter().copied().collect();
        let mut indeg: BTreeMap<i32, usize> = BTreeMap::new();
        let mut dependants: HashMap<i32, Vec<i32>> = HashMap::new();
        for &id in &inset {
            indeg.entry(id).or_insert(0);
            for p in self.prereqs.get(&id).into_iter().flatten() {
                if inset.contains(p) {
                    *indeg.entry(id).or_insert(0) += 1;
                    dependants.entry(*p).or_default().push(id);
                }
            }
        }
        let order = |a: &i32, b: &i32| less(*a, *b).then(a.cmp(b));
        let mut ready: Vec<i32> = indeg
            .iter()
            .filter(|(_, d)| **d == 0)
            .map(|(id, _)| *id)
            .collect();
        let mut out = Vec::with_capacity(inset.len());
        while !ready.is_empty() {
            ready.sort_by(order);
            let id = ready.remove(0);
            out.push(id);
            for d in dependants.get(&id).into_iter().flatten() {
                let e = indeg.get_mut(d).expect("dependant is in the set");
                *e -= 1;
                if *e == 0 {
                    ready.push(*d);
                }
            }
        }
        out
    }

    /// Skills whose name contains `q` (case-insensitive), up to `limit` results (0 = all).
    pub fn search(&self, q: &str, limit: usize) -> Vec<&Skill> {
        let q = q.trim().to_lowercase();
        let mut out = Vec::new();
        for s in &self.ordered {
            if q.is_empty() || s.name.to_lowercase().contains(&q) {
                out.push(s);
                if limit > 0 && out.len() == limit {
                    break;
                }
            }
        }
        out
    }

    /// Exact (case-insensitive) name lookup.
    pub fn by_name(&self, name: &str) -> Option<&Skill> {
        let n = name.trim().to_lowercase();
        self.ordered.iter().find(|s| s.name.to_lowercase() == n)
    }
}

/// Colouring DFS over `next`; returns one cycle, if any.
fn find_cycle(ids: &[i32], next: impl Fn(i32) -> Vec<i32>) -> Option<Vec<i32>> {
    #[derive(Clone, Copy, PartialEq)]
    enum C {
        White,
        Grey,
        Black,
    }
    fn visit(
        id: i32,
        next: &dyn Fn(i32) -> Vec<i32>,
        color: &mut HashMap<i32, C>,
        stack: &mut Vec<i32>,
    ) -> Option<Vec<i32>> {
        color.insert(id, C::Grey);
        stack.push(id);
        for n in next(id) {
            match color.get(&n).copied().unwrap_or(C::White) {
                C::Grey => {
                    let i = stack.iter().position(|x| *x == n).unwrap_or(0);
                    let mut c = stack[i..].to_vec();
                    c.push(n);
                    return Some(c);
                }
                C::White => {
                    if let Some(c) = visit(n, next, color, stack) {
                        return Some(c);
                    }
                }
                C::Black => {}
            }
        }
        stack.pop();
        color.insert(id, C::Black);
        None
    }
    let mut color = HashMap::new();
    let mut stack = Vec::new();
    for &id in ids {
        if color.get(&id).copied().unwrap_or(C::White) == C::White {
            if let Some(c) = visit(id, &next, &mut color, &mut stack) {
                return Some(c);
            }
        }
    }
    None
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct TaxonomyFile {
    #[allow(dead_code)]
    version: i32,
    #[allow(dead_code)]
    about: String,
    extensions: Vec<Skill>,
    prerequisites: Vec<PrereqEdge>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct PrereqEdge {
    skill: i32,
    requires: Vec<i32>,
    #[allow(dead_code)]
    #[serde(default)]
    note: Option<String>,
}

/// Decodes the official skills.json and the extension file into a validated graph.
/// Unknown JSON fields are rejected.
pub fn parse(official: &str, extension: &str) -> anyhow::Result<Graph> {
    let base: Vec<Skill> =
        serde_json::from_str(official).map_err(|e| anyhow::anyhow!("decode skills.json: {e}"))?;
    let ext: TaxonomyFile = serde_json::from_str(extension)
        .map_err(|e| anyhow::anyhow!("decode taxonomy extension: {e}"))?;
    let mut all = Vec::with_capacity(base.len() + ext.extensions.len());
    all.extend(base.into_iter().map(|s| Skill {
        source: Source::Official,
        ..s
    }));
    all.extend(ext.extensions.into_iter().map(|s| Skill {
        source: Source::Extension,
        ..s
    }));
    let mut pre: BTreeMap<i32, Vec<i32>> = BTreeMap::new();
    for p in ext.prerequisites {
        pre.entry(p.skill).or_default().extend(p.requires);
    }
    Ok(Graph::new(all, &pre)?)
}

/// Writes the graph into PostgreSQL in one transaction. Idempotent: skills are upserted and
/// prerequisite edges replaced.
pub async fn import(pool: &PgPool, g: &Graph) -> anyhow::Result<()> {
    let mut tx = pool.begin().await?;
    for s in &g.ordered {
        sqlx::query(
            "INSERT INTO skills (id, name, source) VALUES ($1, $2, $3)
             ON CONFLICT (id) DO UPDATE SET name = EXCLUDED.name, source = EXCLUDED.source",
        )
        .bind(s.id)
        .bind(&s.name)
        .bind(s.source.as_str())
        .execute(&mut *tx)
        .await?;
    }
    // Parents in a second pass so insertion order never violates the FK.
    for s in &g.ordered {
        sqlx::query("UPDATE skills SET parent_id = $2 WHERE id = $1")
            .bind(s.id)
            .bind(s.parent_id)
            .execute(&mut *tx)
            .await?;
    }
    sqlx::query("DELETE FROM skill_prerequisites")
        .execute(&mut *tx)
        .await?;
    for s in &g.ordered {
        for p in g.prereqs.get(&s.id).into_iter().flatten() {
            sqlx::query(
                "INSERT INTO skill_prerequisites (skill_id, prerequisite_id) VALUES ($1, $2)",
            )
            .bind(s.id)
            .bind(*p)
            .execute(&mut *tx)
            .await?;
        }
    }
    tx.commit().await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sk(id: i32, name: &str, parent: Option<i32>) -> Skill {
        Skill {
            id,
            name: name.into(),
            parent_id: parent,
            source: Source::Official,
        }
    }

    fn graph(edges: &[(i32, &[i32])]) -> Result<Graph, GraphError> {
        let all = vec![
            sk(1, "A", None),
            sk(2, "B", Some(1)),
            sk(3, "C", Some(1)),
            sk(4, "D", None),
        ];
        let pre: BTreeMap<i32, Vec<i32>> = edges.iter().map(|(k, v)| (*k, v.to_vec())).collect();
        Graph::new(all, &pre)
    }

    #[test]
    fn rejects_duplicates_unknown_parents_and_cycles() {
        let err = Graph::new(
            vec![sk(1, "A", None), sk(1, "B", None), sk(2, "a", None)],
            &BTreeMap::new(),
        )
        .unwrap_err();
        assert!(err.0.iter().any(|p| p.contains("duplicate skill id 1")));
        assert!(err.0.iter().any(|p| p.contains("duplicate skill name")));
        let err = Graph::new(vec![sk(1, "A", Some(9))], &BTreeMap::new()).unwrap_err();
        assert!(err.0[0].contains("unknown parent 9"));
        let err = graph(&[(2, &[3]), (3, &[2])]).unwrap_err();
        assert!(err.0[0].starts_with("prerequisite cycle"), "{:?}", err.0);
        let err = Graph::new(
            vec![Skill {
                source: Source::Extension,
                ..sk(5, "E", None)
            }],
            &BTreeMap::new(),
        )
        .unwrap_err();
        assert!(err.0[0].contains(">= 10000"));
    }

    #[test]
    fn topo_order_puts_prerequisites_first() {
        let g = graph(&[(3, &[2]), (2, &[4])]).unwrap();
        assert_eq!(
            g.topo_order(&[3, 2, 4, 1], |_, _| Ordering::Equal),
            vec![1, 4, 2, 3]
        );
        assert_eq!(g.prerequisite_closure(&[3]), vec![2, 4]);
        assert_eq!(g.depth(3), 2);
        assert_eq!(g.category(3), 1);
        assert_eq!(g.ancestors(2), vec![1]);
    }

    #[test]
    fn embedded_seed_data_is_valid() {
        let g = parse(
            include_str!("../skills.json"),
            include_str!("../seeds/taxonomy.json"),
        )
        .unwrap();
        assert!(g.len() > 100);
        assert_eq!(g.get(10001).unwrap().source, Source::Extension);
        assert_eq!(g.by_name("golang").unwrap().id, 52);
    }

    #[test]
    fn level_names() {
        assert_eq!(Level::INTERMEDIATE.to_string(), "Intermediate");
        assert!(!Level::NONE.valid());
        assert!(Level::EXPERT.valid());
    }
}
