//! Deterministic skill-gap analysis against the skill graph. The LLM never decides what is
//! missing; it may only explain these results.

use std::collections::{BTreeMap, HashMap};

use serde::Serialize;

use crate::skills::{Graph, Level};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Status {
    Met,
    /// Held, but below target.
    Partial,
    /// Not held at all.
    Missing,
}

impl Status {
    pub fn as_str(self) -> &'static str {
        match self {
            Status::Met => "met",
            Status::Partial => "partial",
            Status::Missing => "missing",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Status::Met => "Met",
            Status::Partial => "Below target",
            Status::Missing => "Missing",
        }
    }
}

/// Target for a prerequisite that is not an explicit goal requirement but is needed before one.
pub const IMPLIED_LEVEL: Level = Level::BASIC;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Requirement {
    pub skill_id: i32,
    pub target: Level,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Item {
    pub skill_id: i32,
    pub name: String,
    pub current: Level,
    pub target: Level,
    pub status: Status,
    /// A prerequisite gap not explicitly listed in the goal.
    pub implied: bool,
    /// Explicit requirements that depend on this implied skill.
    pub required_by: Vec<i32>,
    pub prerequisites: Vec<i32>,
    pub depth: usize,
}

impl Item {
    /// Levels still missing.
    pub fn delta(&self) -> i16 {
        (self.target.0 - self.current.0).max(0)
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct GapResult {
    pub items: Vec<Item>,
    pub met: usize,
    pub partial: usize,
    pub missing: usize,
    pub implied: usize,
    pub coverage_pct: i32,
}

impl GapResult {
    /// Items that are not met, in learning order.
    pub fn gaps(&self) -> Vec<&Item> {
        self.items
            .iter()
            .filter(|i| i.status != Status::Met)
            .collect()
    }

    pub fn item(&self, skill_id: i32) -> Option<&Item> {
        self.items.iter().find(|i| i.skill_id == skill_id)
    }
}

/// Compares current levels with goal requirements.
///
/// Every transitive prerequisite of an unmet requirement that the user holds below
/// `IMPLIED_LEVEL` becomes an implied gap. Coverage is Σ min(current, target) / Σ target over
/// explicit requirements, so partial knowledge counts proportionally.
pub fn analyze(g: &Graph, current: &HashMap<i32, Level>, reqs: &[Requirement]) -> GapResult {
    let mut res = GapResult::default();
    let mut explicit: BTreeMap<i32, Level> = BTreeMap::new();
    for r in reqs {
        if g.has(r.skill_id) && r.target.valid() {
            let e = explicit.entry(r.skill_id).or_insert(r.target);
            *e = (*e).max(r.target);
        }
    }
    let have = |id: i32| current.get(&id).copied().unwrap_or(Level::NONE);

    let (mut sum_target, mut sum_have) = (0i32, 0i32);
    let mut unmet = Vec::new();
    let mut items: HashMap<i32, Item> = HashMap::new();
    for (&id, &target) in &explicit {
        let h = have(id);
        sum_target += i32::from(target.0);
        sum_have += i32::from(h.min(target).0);
        let status = if h >= target {
            res.met += 1;
            Status::Met
        } else if h == Level::NONE {
            res.missing += 1;
            unmet.push(id);
            Status::Missing
        } else {
            res.partial += 1;
            unmet.push(id);
            Status::Partial
        };
        items.insert(
            id,
            Item {
                skill_id: id,
                name: g.name(id),
                current: h,
                target,
                status,
                implied: false,
                required_by: vec![],
                prerequisites: g.prerequisites(id),
                depth: g.depth(id),
            },
        );
    }

    for &root in &unmet {
        for p in g.prerequisite_closure(&[root]) {
            if explicit.contains_key(&p) || have(p) >= IMPLIED_LEVEL {
                continue;
            }
            let it = items.entry(p).or_insert_with(|| {
                res.implied += 1;
                let cur = have(p);
                Item {
                    skill_id: p,
                    name: g.name(p),
                    current: cur,
                    target: IMPLIED_LEVEL,
                    status: if cur == Level::NONE {
                        Status::Missing
                    } else {
                        Status::Partial
                    },
                    implied: true,
                    required_by: vec![],
                    prerequisites: g.prerequisites(p),
                    depth: g.depth(p),
                }
            });
            if !it.required_by.contains(&root) {
                it.required_by.push(root);
                it.required_by.sort_unstable();
            }
        }
    }

    let ids: Vec<i32> = items.keys().copied().collect();
    let order = g.topo_order(&ids, |a, b| {
        let (x, y) = (&items[&a], &items[&b]);
        x.depth
            .cmp(&y.depth)
            .then(y.delta().cmp(&x.delta()))
            .then(x.name.cmp(&y.name))
    });
    res.items = order
        .into_iter()
        .map(|id| items.remove(&id).expect("ordered id exists"))
        .collect();
    res.coverage_pct = if sum_target > 0 {
        sum_have * 100 / sum_target
    } else {
        100
    };
    res
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::skills::{Skill, Source};

    fn g() -> Graph {
        let s = |id, name: &str| Skill {
            id,
            name: name.into(),
            parent_id: None,
            source: Source::Official,
        };
        let pre = BTreeMap::from([(3, vec![2]), (2, vec![1])]);
        Graph::new(
            vec![s(1, "HTML"), s(2, "CSS"), s(3, "React"), s(4, "Go")],
            &pre,
        )
        .unwrap()
    }

    #[test]
    fn classifies_and_adds_implied_prerequisites() {
        let cur = HashMap::from([(4, Level::ADVANCED), (1, Level::BEGINNER)]);
        let reqs = [
            Requirement {
                skill_id: 3,
                target: Level::INTERMEDIATE,
            },
            Requirement {
                skill_id: 4,
                target: Level::INTERMEDIATE,
            },
        ];
        let r = analyze(&g(), &cur, &reqs);
        assert_eq!((r.met, r.partial, r.missing, r.implied), (1, 0, 1, 2));
        let names: Vec<_> = r.gaps().iter().map(|i| i.name.as_str()).collect();
        assert_eq!(names, ["HTML", "CSS", "React"]);
        let html = r.item(1).unwrap();
        assert!(html.implied && html.status == Status::Partial && html.required_by == vec![3]);
        assert_eq!(r.coverage_pct, 3 * 100 / 6);
    }

    #[test]
    fn no_requirements_is_full_coverage_and_bad_targets_are_ignored() {
        let r = analyze(
            &g(),
            &HashMap::new(),
            &[
                Requirement {
                    skill_id: 99,
                    target: Level::BASIC,
                },
                Requirement {
                    skill_id: 1,
                    target: Level(9),
                },
            ],
        );
        assert_eq!(r.coverage_pct, 100);
        assert!(r.items.is_empty());
    }

    #[test]
    fn requirement_change_recalculates() {
        let cur = HashMap::from([(4, Level::BASIC)]);
        let a = analyze(
            &g(),
            &cur,
            &[Requirement {
                skill_id: 4,
                target: Level::BASIC,
            }],
        );
        let b = analyze(
            &g(),
            &cur,
            &[Requirement {
                skill_id: 4,
                target: Level::EXPERT,
            }],
        );
        assert_eq!(a.met, 1);
        assert_eq!(b.partial, 1);
        assert_eq!(b.coverage_pct, 40);
    }
}
