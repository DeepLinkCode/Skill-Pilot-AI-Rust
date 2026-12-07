//! Overview, My Skills and Skill Intelligence pages.

use std::collections::HashMap;

use maud::{Markup, html};

use super::layout::*;
use super::svg;
use crate::agent::Message;
use crate::gaps::{GapResult, Item, Status as GapStatus};
use crate::goals::{Goal, KINDS};
use crate::profile::{LEARNING_STYLES, Profile, UserSkill};
use crate::roadmap::{Event, Path};
use crate::skillimport::Match;
use crate::skills::{Graph, Level, Source};

pub struct OverviewData {
    pub profile: Profile,
    pub skills: Vec<UserSkill>,
    pub goal: Option<Goal>,
    pub gaps: GapResult,
    pub path: Option<Path>,
    pub stale: bool,
    pub messages: Vec<Message>,
    pub events: Vec<Event>,
}

fn event_text(e: &Event) -> String {
    format!("{} → {}", e.from_status.label(), e.to_status.label())
}

pub fn overview(c: &Chrome, d: &OverviewData) -> Markup {
    let p = &d.profile;
    layout(
        c,
        html! {
            (page_head("Overview", "Where you stand, where you're going, and what to do next.", html! { a.btn href="/mentor" { "Ask AI Mentor" } }))
            section.grid.g3 {
                article.card {
                    h2.card-title { "Profile" }
                    p.big-text { (p.display_name) }
                    p.muted { (p.job_title) " · " (years(p.experience_years)) " years" }
                    p.small { (d.skills.len()) " skills recorded · " (p.hours_per_week) " h/week · " (p.learning_style) }
                    @if !p.career_goal.is_empty() { p.small.quote { "\u{201c}" (p.career_goal) "\u{201d}" } }
                    a.link href="/skills" { "Edit Skill DNA →" }
                }
                article.card {
                    h2.card-title { "Target" }
                    @if let Some(g) = &d.goal {
                        p.big-text { (g.title) }
                        p.muted { (kind_label(&g.kind)) " · " (g.requirements.len()) " required skills" }
                        div.stat-row {
                            div { strong.accent { (d.gaps.coverage_pct) "%" } small { "coverage" } }
                            div { strong { (d.gaps.missing + d.gaps.partial) } small { "gaps" } }
                            div { strong { (d.gaps.implied) } small { "prerequisites" } }
                        }
                        (meter(d.gaps.coverage_pct, "skill coverage"))
                        a.link href="/intel" { "See gap analysis →" }
                    } @else {
                        (empty("No goal yet", "Pick a target role or project to compute your gaps.", html! { a.btn.primary href="/intel" { "Choose a goal" } }))
                    }
                }
                article.card {
                    h2.card-title { "Learning progress" }
                    @if let Some(path) = &d.path {
                        @let s = path.stats();
                        p.big-text { (s.percent) "%" }
                        p.muted { (s.completed) " of " (s.total) " milestones · " (s.hours_total - s.hours_done) " h remaining" }
                        (meter(s.percent, "roadmap progress"))
                        @if d.stale { p.alert.warn.small { "Your goal changed since this roadmap was built. " a href="/roadmap" { "Replan →" } } }
                        a.link href="/progress" { "View progress →" }
                    } @else if d.goal.is_some() {
                        (empty("No roadmap yet", "Generate a dependency-ordered plan for your gaps.", html! {
                            form method="post" action="/roadmap/build" hx-post="/roadmap/build" hx-target="#main" hx-select="#main" hx-swap="outerHTML" {
                                button.btn.primary type="submit" { "Generate roadmap" }
                            }
                        }))
                    } @else {
                        p.muted { "Choose a goal first." }
                    }
                }
            }
            section.grid.g2 {
                article.card.highlight {
                    h2.card-title { "Next recommended action" }
                    @match d.path.as_ref().map(|p| p.next()) {
                        Some(Some(next)) => {
                            p.eyebrow { "Milestone #" (next.position) " · " (next.status.label()) }
                            h3 { (next.title) }
                            p.muted { (next.description) }
                            p.small { strong { "Assignment:" } " " (next.assignment.title) " · ~" (next.estimated_hours) " h" }
                            div.row {
                                a.btn.primary href=(format!("/roadmap#step-{}", next.id)) { "Open milestone" }
                                a.btn.ghost href="/mentor" { "Ask the mentor about it" }
                            }
                        }
                        Some(None) => p.muted { "No milestone is ready. Everything is completed, skipped or blocked — check your roadmap." },
                        None => p.muted { "Generate a roadmap to get a recommendation." },
                    }
                }
                article.card {
                    h2.card-title { "Biggest gaps" }
                    @if d.goal.is_some() {
                        @let top = top_gaps(&d.gaps, 5);
                        @if top.is_empty() { p.muted { "You meet every explicit requirement of this goal. \u{1f389}" } }
                        ul.gap-list {
                            @for it in top {
                                li { span { (it.name) } (level_pips(it.current.0, it.target.0)) span class=(format!("tag {}", it.status.as_str())) { (it.status.label()) } }
                            }
                        }
                    } @else { p.muted { "No goal selected." } }
                }
            }
            section.grid.g2 {
                article.card {
                    h2.card-title { "Recent AI Mentor activity" }
                    @if d.messages.is_empty() { p.muted { "No conversations yet. " a href="/mentor" { "Start one →" } } }
                    ul.activity {
                        @for m in &d.messages {
                            li {
                                span class=(format!("who-tag {}", m.role)) { (m.role) }
                                span.truncate { (truncate(&m.content, 140)) }
                                @if m.role == "assistant" { (mode_tag(m.mode.as_str())) }
                            }
                        }
                    }
                }
                article.card {
                    h2.card-title { "Recent progress" }
                    @if d.events.is_empty() { p.muted { "No milestone updates yet." } }
                    ul.activity {
                        @for e in &d.events {
                            li {
                                span.truncate { strong { (e.skill_name) } " " (event_text(e)) }
                                small.muted { (origin_label(&e.origin)) " · " (when(Some(e.created_at))) }
                            }
                        }
                    }
                }
            }
        },
    )
}

pub fn events_list(events: &[Event]) -> Markup {
    html! {
        ul.activity {
            @for e in events {
                li {
                    span.truncate { strong { (e.skill_name) } " " (event_text(e)) }
                    small.muted { (origin_label(&e.origin)) " · " (when(Some(e.created_at))) }
                }
            }
        }
    }
}

// ---- My Skills ----

pub fn skills_page(
    c: &Chrome,
    profile: &Profile,
    list: &[UserSkill],
    g: &Graph,
    errs: &HashMap<String, String>,
) -> Markup {
    layout(
        c,
        html! {
            (page_head("My Skills", "Your Skill DNA: self-reported proficiency and experience. SkillPilot never invents these values.", html! {}))
            section.grid.g2.wide-left {
                article.card { h2.card-title { "Skills" } (skill_table(list)) }
                div.stack {
                    article.card { h2.card-title { "Add or update a skill" } (add_skill_form(g, errs)) }
                    article.card { h2.card-title { "Import from CV, go.mod or package.json" } (import_form()) }
                    article.card { h2.card-title { "Profile" } (profile_form(profile, errs)) }
                }
            }
        },
    )
}

fn source_label(s: &str) -> &'static str {
    if s == "milestone" {
        "from milestone"
    } else {
        "self-reported"
    }
}

pub fn skill_table(list: &[UserSkill]) -> Markup {
    html! {
        div #skill-table {
            @if list.is_empty() {
                (empty("No skills yet", "Add the skills you already have so gap analysis can start from your real level.", html! {}))
            } @else {
                table.table {
                    thead { tr { th { "Skill" } th { "Proficiency" } th { "Years" } th { "Source" } th {} } }
                    tbody {
                        @for s in list {
                            tr {
                                td { strong { (s.name) } }
                                td {
                                    form.inline method="post" action="/skills" hx-post="/skills" hx-target="#skill-table" hx-swap="outerHTML" hx-trigger="change" {
                                        input type="hidden" name="skill_id" value=(s.skill_id);
                                        input type="hidden" name="years" value=(years(s.years));
                                        select name="proficiency" aria-label=(format!("Proficiency for {}", s.name)) {
                                            @for l in Level::all() { option value=(l.0) selected[l == s.proficiency] { (l.0) " · " (l) } }
                                        }
                                        noscript { button.btn.small type="submit" { "Save" } }
                                    }
                                }
                                td { (years(s.years)) }
                                td { span.tag.milestone[s.source == "milestone"] { (source_label(&s.source)) } }
                                td.right {
                                    form method="post" action=(format!("/skills/{}/delete", s.skill_id)) hx-post=(format!("/skills/{}/delete", s.skill_id))
                                        hx-target="#skill-table" hx-swap="outerHTML" hx-confirm=(format!("Remove {} from your profile?", s.name)) {
                                        button.btn.ghost.small.danger type="submit" aria-label=(format!("Remove {}", s.name)) { "Remove" }
                                    }
                                }
                            }
                        }
                    }
                }
                p.small.muted { "\u{201c}self-reported\u{201d} = entered by you. \u{201c}from milestone\u{201d} = a level you accepted after completing a roadmap milestone." }
            }
        }
    }
}

fn field_error(errs: &HashMap<String, String>, key: &str) -> Markup {
    html! { @if let Some(e) = errs.get(key) { p.field-error { (e) } } }
}

fn skill_options(g: &Graph, id: &str) -> Markup {
    html! { datalist id=(id) { @for s in g.all() { option value=(s.name) {} } } }
}

pub fn add_skill_form(g: &Graph, errs: &HashMap<String, String>) -> Markup {
    html! {
        form #add-skill.form method="post" action="/skills" hx-post="/skills" hx-target="#skill-table" hx-swap="outerHTML" {
            label { "Skill" input name="skill_name" list="skill-options" placeholder="Search the skill graph…" required autocomplete="off"; (skill_options(g, "skill-options")) }
            (field_error(errs, "skill_id"))
            div.row {
                label { "Proficiency" select name="proficiency" { @for l in Level::all() { option value=(l.0) selected[l == Level::INTERMEDIATE] { (l.0) " · " (l) } } } }
                label { "Years" input name="years" type="number" min="0" max="60" step="0.5" value="1"; }
            }
            button.btn.primary type="submit" { "Save skill" }
            p.small.muted { (g.len()) " skills: the official Proxify taxonomy plus a few SkillPilot extensions (marked on Skill Intelligence)." }
        }
    }
}

pub fn profile_form(p: &Profile, errs: &HashMap<String, String>) -> Markup {
    html! {
        form #profile-form.form method="post" action="/profile" hx-post="/profile" hx-target="#profile-form" hx-swap="outerHTML" {
            label { "Display name " input name="display_name" value=(p.display_name) required maxlength="80"; }
            (field_error(errs, "display_name"))
            label { "Current role " input name="job_title" value=(p.job_title) maxlength="120"; }
            div.row {
                label { "Experience (years) " input name="experience_years" type="number" min="0" max="60" step="0.5" value=(years(p.experience_years)); }
                label { "Hours / week " input name="hours_per_week" type="number" min="1" max="60" value=(p.hours_per_week); }
            }
            (field_error(errs, "experience_years"))
            (field_error(errs, "hours_per_week"))
            label { "Learning preference" select name="learning_style" { @for s in LEARNING_STYLES { option value=(s) selected[s == p.learning_style] { (s) } } } }
            label { "Career goal (free text) " textarea name="career_goal" rows="2" maxlength="500" { (p.career_goal) } }
            button.btn type="submit" { "Save profile" }
        }
    }
}

pub fn import_form() -> Markup {
    html! {
        form.form method="post" action="/skills/import/preview" hx-post="/skills/import/preview" hx-target="#import-review" hx-swap="innerHTML" {
            label { "Paste text" textarea name="text" rows="5" maxlength="20000" required placeholder="Paste your CV or LinkedIn summary, a go.mod, or a package.json…" {} }
            button.btn type="submit" { "Detect skills" }
            p.small.muted { "Matched against the skill graph in Rust; no AI and nothing is saved until you confirm. Levels come only from phrases like \u{201c}5 years of Go\u{201d}; otherwise Basic." }
        }
        div #import-review {}
    }
}

pub struct ImportRow {
    pub m: Match,
    pub current: Level,
}

pub fn import_review(kind: &str, rows: &[ImportRow]) -> Markup {
    html! {
        @if rows.is_empty() {
            p.alert.info.small { "No skills from the graph were found in that text." }
        } @else {
            form.import-review method="post" action="/skills/import" hx-post="/skills/import" hx-target="#skill-table" hx-swap="outerHTML" {
                p.small.muted { "Detected " (rows.len()) " skills from " (kind) ". Untick anything wrong, adjust levels, then import." }
                table.table.compact {
                    thead { tr { th { span.sr-only { "Import" } } th { "Skill and evidence" } th { "Level" } } }
                    tbody {
                        @for r in rows {
                            tr {
                                td {
                                    input type="hidden" name="skill_id" value=(r.m.skill_id);
                                    input type="hidden" name=(format!("years_{}", r.m.skill_id)) value=(years(r.m.years));
                                    input type="checkbox" name=(format!("keep_{}", r.m.skill_id)) checked[r.current < r.m.level] aria-label=(format!("Import {}", r.m.name));
                                }
                                td {
                                    strong { (r.m.name) }
                                    @if r.current.0 > 0 { small.muted { " · now " (r.current) } }
                                    div.small.muted.evidence { (r.m.evidence) }
                                }
                                td {
                                    select name=(format!("level_{}", r.m.skill_id)) aria-label=(format!("Level for {}", r.m.name)) {
                                        @for l in Level::all() { option value=(l.0) selected[l == r.m.level] { (l) } }
                                    }
                                }
                            }
                        }
                    }
                }
                button.btn.primary type="submit" { "Import selected" }
            }
        }
    }
}

// ---- Skill Intelligence ----

pub struct IntelData<'a> {
    pub goal: Option<Goal>,
    pub goals: Vec<Goal>,
    pub templates: Vec<Goal>,
    pub gaps: GapResult,
    pub graph: &'a Graph,
    pub has_path: bool,
    pub stale: bool,
}

const SWAP_MAIN: &str = "outerHTML";

pub fn intel(c: &Chrome, d: &IntelData) -> Markup {
    layout(
        c,
        html! {
            (page_head("Skill Intelligence", "Deterministic gap analysis on the skill graph. The AI only explains these results; it never computes them.", html! {}))
            section.grid.g2.wide-left {
                div.stack {
                    (goal_card(d))
                    @if d.goal.is_some() { (gap_panel(d)) }
                }
                div.stack {
                    article.card {
                        h2.card-title { "Change goal" }
                        form.form method="post" action="/goals/activate" hx-post="/goals/activate" hx-target="#main" hx-select="#main" hx-swap=(SWAP_MAIN) {
                            label { "Start from a template" select name="template" { @for t in &d.templates { option value=(t.template_key) { (t.title) " (" (t.requirements.len()) " skills)" } } } }
                            button.btn type="submit" { "Use template" }
                        }
                        @if d.goals.len() > 1 {
                            form.form method="post" action="/goals/switch" hx-post="/goals/switch" hx-target="#main" hx-select="#main" hx-swap=(SWAP_MAIN) {
                                label { "Or switch to one of your goals" select name="goal_id" {
                                    @for g in &d.goals { option value=(g.id) selected[d.goal.as_ref().is_some_and(|a| a.id == g.id)] { (g.title) } }
                                } }
                                button.btn.ghost type="submit" { "Switch" }
                            }
                        }
                        details {
                            summary { "Create a custom goal" }
                            form.form method="post" action="/goals" hx-post="/goals" hx-target="#main" hx-select="#main" hx-swap=(SWAP_MAIN) {
                                label { "Title " input name="title" required maxlength="120" placeholder="e.g. Build a SaaS backend in Rust"; }
                                label { "Kind" select name="kind" { @for k in KINDS { option value=(k) { (kind_label(k)) } } } }
                                label { "Description " textarea name="description" rows="2" maxlength="1000" {} }
                                button.btn type="submit" { "Create goal" }
                                p.small.muted { "Then add required skills below." }
                            }
                        }
                        p.small.muted { "Templates are curated, transparent starting points — not an industry standard. Your copy is yours to edit." }
                    }
                    @if d.goal.is_some() { (recommendations(d)) }
                }
            }
            @if d.goal.is_some() && !d.gaps.gaps().is_empty() { (dependency_map(&d.gaps, d.graph)) }
        },
    )
}

fn goal_card(d: &IntelData) -> Markup {
    html! {
        article #goal-card.card {
            @if let Some(goal) = &d.goal {
                div.card-head {
                    div { p.eyebrow { (kind_label(&goal.kind)) } h2 { (goal.title) } p.muted { (goal.description) } }
                    div.coverage-ring { strong { (d.gaps.coverage_pct) "%" } small { "coverage" } }
                }
                @if d.stale {
                    div.alert.warn {
                        "Requirements changed since your roadmap was built. "
                        form.inline method="post" action="/roadmap/build" hx-post="/roadmap/build" hx-target="#main" hx-select="#main" hx-swap=(SWAP_MAIN) {
                            input type="hidden" name="reason" value="goal requirements edited";
                            button.btn.small.primary type="submit" { "Replan roadmap" }
                        }
                    }
                }
                h3.section-title { "Requirements " small.muted { "— edit to recalculate instantly" } }
                table.table {
                    thead { tr { th { "Skill" } th { "You" } th { "Target" } th { "Status" } th {} } }
                    tbody {
                        @for r in &goal.requirements {
                            @let it = d.gaps.item(r.skill_id);
                            @let cur = it.map(|i| i.current).unwrap_or(Level::NONE);
                            @let st = it.map(|i| i.status).unwrap_or(GapStatus::Missing);
                            tr {
                                td {
                                    strong { (r.name) }
                                    @if d.graph.get(r.skill_id).is_some_and(|s| s.source == Source::Extension) {
                                        " " span.tag.ext title="Added by SkillPilot; not in the official taxonomy" { "ext" }
                                    }
                                }
                                td { (level_pips(cur.0, r.target.0)) }
                                td {
                                    form.inline method="post" action=(format!("/goals/{}/requirements", goal.id)) hx-post=(format!("/goals/{}/requirements", goal.id))
                                        hx-target="#main" hx-select="#main" hx-swap=(SWAP_MAIN) hx-trigger="change" {
                                        input type="hidden" name="skill_id" value=(r.skill_id);
                                        select name="target_level" aria-label=(format!("Target level for {}", r.name)) {
                                            @for l in Level::all() { option value=(l.0) selected[l == r.target] { (l) } }
                                        }
                                    }
                                }
                                td { span class=(format!("tag {}", st.as_str())) { (st.label()) } }
                                td.right {
                                    form method="post" action=(format!("/goals/{}/requirements/{}/delete", goal.id, r.skill_id))
                                        hx-post=(format!("/goals/{}/requirements/{}/delete", goal.id, r.skill_id)) hx-target="#main" hx-select="#main" hx-swap=(SWAP_MAIN) {
                                        button.btn.ghost.small.danger type="submit" aria-label=(format!("Remove requirement {}", r.name)) { "Remove" }
                                    }
                                }
                            }
                        }
                    }
                }
                form.form.row-form method="post" action=(format!("/goals/{}/requirements", goal.id)) hx-post=(format!("/goals/{}/requirements", goal.id))
                    hx-target="#main" hx-select="#main" hx-swap=(SWAP_MAIN) {
                    input name="skill_name" list="skill-options-goal" placeholder="Add a required skill…" required autocomplete="off" aria-label="Skill";
                    (skill_options(d.graph, "skill-options-goal"))
                    select name="target_level" aria-label="Target level" { @for l in Level::all() { option value=(l.0) selected[l == Level::INTERMEDIATE] { (l) } } }
                    button.btn type="submit" { "Add" }
                }
            } @else {
                (empty("No goal selected", "Choose a template or create a custom goal on the right.", html! {}))
            }
        }
    }
}

fn required_by_names(r: &GapResult, ids: &[i32]) -> String {
    ids.iter()
        .filter_map(|id| r.item(*id).map(|i| i.name.clone()))
        .collect::<Vec<_>>()
        .join(", ")
}

fn gap_panel(d: &IntelData) -> Markup {
    html! {
        (skill_radar(&d.gaps))
        article.card {
            h2.card-title { "Gap summary" }
            div.stat-row {
                div { strong.ok { (d.gaps.met) } small { "met" } }
                div { strong.warn { (d.gaps.partial) } small { "below target" } }
                div { strong.bad { (d.gaps.missing) } small { "missing" } }
                div { strong.accent2 { (d.gaps.implied) } small { "implied prerequisites" } }
            }
            @if d.gaps.gaps().is_empty() { p.muted { "No gaps — you meet every requirement." } }
            ol.gap-order {
                @for it in d.gaps.gaps() {
                    li {
                        div {
                            strong { (it.name) }
                            @if it.implied {
                                " " span.tag.implied title="Not listed in the goal, but required before another requirement" { "prerequisite" }
                                " " small.muted { "for " (required_by_names(&d.gaps, &it.required_by)) }
                            }
                        }
                        div.row.tight { (level_pips(it.current.0, it.target.0)) small.muted { (it.current) " → " (it.target) } }
                    }
                }
            }
            p.small.muted { "Order = learning order: curated prerequisites first (topological sort), then larger gaps." }
        }
    }
}

fn recommendations(d: &IntelData) -> Markup {
    let gaps = d.gaps.gaps();
    html! {
        article.card {
            h2.card-title { "Recommendations" }
            ul.bullets {
                @if let Some(first) = gaps.first() {
                    li { "Start with " strong { (first.name) } " — nothing else in your gap list depends on skills you lack before it." }
                    @if d.gaps.implied > 0 { li { (d.gaps.implied) " prerequisite skill(s) were added automatically from the skill graph so later steps make sense." } }
                    @if let Some(top) = top_gaps(&d.gaps, 1).first() {
                        li { "Your largest gap is " strong { (top.name) } " (" (top.current) " → " (top.target) "); plan the most time for it." }
                    }
                } @else {
                    li { "You're ready for this goal. Consider raising targets or choosing a more ambitious goal." }
                }
                @if !d.has_path {
                    li {
                        form.inline method="post" action="/roadmap/build" hx-post="/roadmap/build" hx-target="#main" hx-select="#main" hx-swap=(SWAP_MAIN) {
                            button.btn.small.primary type="submit" { "Generate my roadmap" }
                        }
                    }
                } @else { li { a href="/roadmap" { "Open your roadmap →" } } }
                li { a href="/mentor" { "Ask the AI Mentor" } " to explain any gap in context." }
            }
        }
    }
}

/// Gap items grouped by prerequisite depth.
fn depth_columns<'a>(items: &[&'a Item]) -> Vec<Vec<&'a Item>> {
    let mut cols: Vec<Vec<&Item>> = Vec::new();
    for it in items {
        while cols.len() <= it.depth {
            cols.push(vec![]);
        }
        cols[it.depth].push(it);
    }
    cols.into_iter().filter(|c| !c.is_empty()).collect()
}

fn dependency_map(r: &GapResult, g: &Graph) -> Markup {
    let gaps = r.gaps();
    html! {
        section.card {
            h2.card-title { "Skill dependency map" }
            p.small.muted { "Columns are prerequisite depth: everything in a column only depends on columns to its left. Arrows list in-path prerequisites. Taxonomy category is shown under each skill." }
            div.depmap {
                @for (i, col) in depth_columns(&gaps).iter().enumerate() {
                    div.depcol {
                        p.eyebrow { "Stage " (i + 1) }
                        @for it in col {
                            @let pre: Vec<String> = it.prerequisites.iter().filter_map(|p| gaps.iter().find(|o| o.skill_id == *p).map(|o| o.name.clone())).collect();
                            div class=(format!("depnode {}{}", it.status.as_str(), if it.implied { " implied" } else { "" })) {
                                strong { (it.name) }
                                small.muted { (g.name(g.category(it.skill_id))) }
                                @if !pre.is_empty() { small.needs { "← " (pre.join(", ")) } }
                            }
                        }
                    }
                }
            }
        }
    }
}

pub fn skill_radar(r: &GapResult) -> Markup {
    let Some(m) = svg::radar(r) else {
        return html! {};
    };
    html! {
        article.card.radar-card {
            h2.card-title { "Skill radar" }
            svg.radar viewBox="0 0 360 360" role="img" aria-labelledby="radar-title radar-desc" {
                title #radar-title { "Current level versus goal target per required skill" }
                desc #radar-desc { (svg::radar_description(r)) }
                @for ring in &m.rings { polygon.radar-ring points=(ring) {} }
                @for a in &m.axes { line.radar-spoke x1=(svg::RADAR_CENTER) y1=(svg::RADAR_CENTER) x2=(a.x2) y2=(a.y2) {} }
                polygon.radar-target points=(m.target) {}
                polygon.radar-current points=(m.current) {}
                @for dot in &m.dots { circle class=(dot.class) cx=(dot.cx) cy=(dot.cy) r="4" { title { (dot.title) } } }
                @for a in &m.axes { text.radar-label x=(a.lx) y=(a.ly) text-anchor=(a.anchor) { title { (a.title) } (a.label) } }
            }
            p.radar-legend.small {
                span.swatch.current aria-hidden="true" {} " You now "
                span.swatch.target aria-hidden="true" {} " Goal target "
                span.muted { "· rings are levels 1–5 · hover a point for details" }
            }
        }
    }
}
