//! Learning Roadmap, Progress and the public shared roadmap.

use std::collections::HashMap;

use maud::{DOCTYPE, Markup, html};

use super::layout::*;
use crate::assignments::{Evaluation, SOURCE_LLM};
use crate::export::Share;
use crate::goals::Goal;
use crate::roadmap::{Change, Event, Path, Status, Step, Summary};
use crate::skills::{Graph, Level};

pub struct RoadmapData<'a> {
    pub path: Option<Path>,
    pub goal: Option<Goal>,
    pub stale: bool,
    pub graph: &'a Graph,
    pub evals: HashMap<i64, Evaluation>,
    pub levels: HashMap<i32, Level>,
    pub share: Share,
}

const SWAP: &str = "outerHTML";

pub fn roadmap(c: &Chrome, d: &RoadmapData) -> Markup {
    layout(
        c,
        html! {
            (page_head("Learning Roadmap", "Dependency-ordered milestones for your gaps. Edit order, statuses and submit assignments.", html! {
                @if d.goal.is_some() {
                    form method="post" action="/roadmap/build" hx-post="/roadmap/build" hx-target="#main" hx-select="#main" hx-swap=(SWAP) {
                        input type="hidden" name="reason" value="manual replan";
                        button.btn.primary[d.path.is_none() || d.stale] type="submit" { @if d.path.is_none() { "Generate roadmap" } @else { "Replan" } }
                    }
                }
            }))
            @match &d.path {
                None => {
                    @if let Some(g) = &d.goal {
                        (empty("No roadmap yet", &format!("Generate a plan for {}.", g.title), html! {}))
                    } @else {
                        (empty("No goal selected", "Choose a goal on Skill Intelligence first.", html! { a.btn.primary href="/intel" { "Choose a goal" } }))
                    }
                }
                Some(path) => {
                    @let s = path.stats();
                    section.card.path-summary {
                        div {
                            p.eyebrow { "Version " (path.version) " · " (path.goal_title) }
                            h2 { (s.completed) " / " (s.total) " milestones · " (s.percent) "%" }
                            p.muted { (s.hours_total - s.hours_done) " of " (s.hours_total) " estimated hours remaining · " (path.reason) }
                        }
                        (meter(s.percent, "roadmap progress"))
                        @if d.stale { p.alert.warn { "Your goal changed since this version was planned. Replan to update the remaining steps — completed work is kept." } }
                        @if path.version > 1 && !path.summary.is_empty() { (change_summary(&path.summary)) }
                    }
                    section.card.export-bar {
                        div {
                            h2.card-title { "Take it with you" }
                            p.small.muted { "Download the plan, add it to your calendar (paced at your hours per week), or share a read-only link." }
                        }
                        div.row.wrap {
                            a.btn.small href="/roadmap/export.md" download hx-boost="false" { "Markdown" }
                            a.btn.small href="/roadmap/export.ics" download hx-boost="false" { "Calendar (.ics)" }
                        }
                        (share_card(d.share, ""))
                    }
                    @let next = path.next().map(|n| n.id);
                    ol.timeline {
                        @for st in &path.steps {
                            li id=(format!("step-{}", st.id)) {
                                (step_card(path, st, d.graph, d.evals.get(&st.id), d.levels.get(&st.skill_id).copied().unwrap_or(Level::NONE), next == Some(st.id)))
                            }
                        }
                    }
                }
            }
        },
    )
}

fn change_list(title: &str, cls: &str, xs: &[Change]) -> Markup {
    html! {
        div {
            h4 class=(cls) { (title) }
            @if xs.is_empty() { p.small.muted { "—" } }
            ul.small { @for x in xs { li { strong { (x.name) } " " span.muted { (x.note) } } } }
        }
    }
}

pub fn change_summary(s: &Summary) -> Markup {
    html! {
        details.changes open {
            summary { "What changed in this version — " (summary_count(s)) }
            div.grid.g4 {
                (change_list("Kept", "ok", &s.kept))
                (change_list("Added / updated", "accent", &s.added))
                (change_list("Dropped (not started)", "warn", &s.dropped))
                (change_list("Completed earlier, kept in history", "accent2", &s.preserved))
            }
        }
    }
}

fn step_url(id: i64, action: &str) -> String {
    format!("/steps/{id}/{action}")
}

pub fn step_card(path: &Path, st: &Step, g: &Graph, ev: Option<&Evaluation>, level: Level, is_next: bool) -> Markup {
    let pending: Vec<String> = path.pending_prereqs(st).iter().map(|s| s.skill_name.clone()).collect();
    html! {
        article id=(format!("card-{}", st.id)) class=(format!("step {}{}", st.status.as_str(), if is_next { " next" } else { "" })) {
            header.step-head {
                span.step-pos { (st.position) }
                div.grow {
                    p.eyebrow {
                        (st.skill_name) " · " (st.from_level) " → " (st.target_level) " · ~" (st.estimated_hours) " h"
                        @if st.implied { " " span.tag.implied { "prerequisite" } }
                        @if st.carried_from.is_some() { " " span.tag title="Carried over from a previous roadmap version" { "carried" } }
                    }
                    h3 { (st.title) }
                }
                span class=(format!("status {}", st.status.as_str())) { (st.status.label()) }
            }
            @if is_next { p.next-flag { "\u{2605} Next recommended step" } }
            @if !pending.is_empty() && !st.status.done() { p.small.muted { "Waiting for: " (pending.join(", ")) } }
            div.step-actions {
                @for to in st.status.allowed() {
                    form.inline method="post" action=(step_url(st.id, "status")) hx-post=(step_url(st.id, "status")) hx-target="#main" hx-select="#main" hx-swap=(SWAP) {
                        input type="hidden" name="status" value=(to.as_str());
                        input type="hidden" name="expected" value=(st.status.as_str());
                        button.btn.small.primary[(*to == Status::InProgress && st.status == Status::NotStarted) || *to == Status::Completed] type="submit" { (action_label(st.status, *to)) }
                    }
                }
                span.spacer {}
                @for (dir, label, arrow) in [("up", "Move up", "\u{2191}"), ("down", "Move down", "\u{2193}")] {
                    form.inline method="post" action=(step_url(st.id, "move")) hx-post=(step_url(st.id, "move")) hx-target="#main" hx-select="#main" hx-swap=(SWAP) {
                        input type="hidden" name="dir" value=(dir);
                        button.btn.ghost.small type="submit" aria-label=(label) title=(label) { (arrow) }
                    }
                }
            }
            @if st.status == Status::Completed && level < st.target_level {
                div.alert.info.small {
                    "Completed. Update your profile: " (st.skill_name) " → " (st.target_level) "? "
                    form.inline method="post" action=(step_url(st.id, "accept-level")) hx-post=(step_url(st.id, "accept-level")) hx-target="#main" hx-select="#main" hx-swap=(SWAP) {
                        button.btn.small type="submit" { "Accept level" }
                    }
                    " " span.muted { "(SkillPilot never changes your levels without your confirmation.)" }
                }
            }
            details open[is_next] {
                summary { "Details, assignment and submission" }
                p { (st.description) }
                div.grid.g2 {
                    div {
                        h4 { "Learning objectives" }
                        ul.bullets.small { @for o in &st.objectives { li { (o) } } }
                        @if !st.prerequisites.is_empty() {
                            p.small { strong { "Prerequisites:" } " " (st.prerequisites.iter().map(|id| g.name(*id)).collect::<Vec<_>>().join(", ")) }
                        }
                        p.small { strong { "Completion criteria:" } " " (st.completion_criteria) }
                    }
                    div {
                        h4 { "Assignment: " (st.assignment.title) }
                        p.small { (st.assignment.brief) }
                        p.small.muted { "Deliverable: " (st.assignment.deliverable) }
                        ul.rubric.small { @for r in &st.assignment.rubric { li { span { (r.description) } span.muted { (r.weight) " pts" } } } }
                    }
                }
                @if !st.status.done() || ev.is_some() {
                    form.form data-eval-form method="post" action=(step_url(st.id, "submit")) hx-post=(step_url(st.id, "submit"))
                        hx-target=(format!("#eval-{}", st.id)) hx-swap="innerHTML" hx-disabled-elt="find button" {
                        label {
                            "Your solution (code or text)"
                            textarea name="content" rows="8" maxlength="20000" required spellcheck="false" placeholder="Paste your code and a short explanation…" {
                                (ev.map(|e| e.content.as_str()).unwrap_or(""))
                            }
                        }
                        div.row {
                            // Disabled while the text is the one already evaluated; app.js re-enables it on edit.
                            button.btn type="submit" disabled[ev.is_some()] data-idle="Submit for evaluation" data-done="Evaluated · edit to resubmit" {
                                @if ev.is_some() { "Evaluated · edit to resubmit" } @else { "Submit for evaluation" }
                            }
                            span.htmx-indicator.inline-thinking.small.muted { span.dots aria-hidden="true" { i {} i {} i {} } " Evaluating against the rubric…" }
                        }
                    }
                }
                div id=(format!("eval-{}", st.id)) { @if let Some(ev) = ev { (evaluation(ev, st)) } }
            }
        }
    }
}

fn eval_source_label(ev: &Evaluation) -> String {
    if ev.source == SOURCE_LLM { format!("AI review · {}", ev.model) } else { "Heuristic rubric check · code not executed".into() }
}

fn eval_list(title: &str, cls: &str, xs: &[String]) -> Markup {
    html! {
        div {
            h5 class=(cls) { (title) }
            @if xs.is_empty() { p.muted { "None." } } @else { ul { @for s in xs { li { (s) } } } }
        }
    }
}

pub fn evaluation(ev: &Evaluation, st: &Step) -> Markup {
    html! {
        div.evaluation.passed[ev.passed] {
            div.eval-head {
                strong.score { (ev.score) small { "/100" } }
                div { strong { @if ev.passed { "Passed" } @else { "Not passed yet" } } p.small.muted { (eval_source_label(ev)) } }
                @if ev.duplicate { span.tag { "same as earlier submission" } }
            }
            @if !ev.notice.is_empty() { p.small.alert.warn { (ev.notice) } }
            @if !ev.content.is_empty() {
                details.submission { summary { "Your submitted solution · " (when(ev.created_at)) } pre { code.hl { (maud::PreEscaped(super::highlight::submission(&ev.content, super::highlight::lang_for_skill(&st.skill_name)))) } } }
            }
            div.grid.g3.small {
                (eval_list("Strengths", "ok", &ev.strengths))
                (eval_list("Issues", "bad", &ev.issues))
                (eval_list("Recommendations", "accent", &ev.recommendations))
            }
            p.small { strong { "Next:" } " " (ev.next_action) }
            @if ev.passed && st.status != Status::Completed {
                form.inline method="post" action=(step_url(st.id, "status")) hx-post=(step_url(st.id, "status")) hx-target="#main" hx-select="#main" hx-swap=(SWAP) {
                    input type="hidden" name="status" value="completed";
                    input type="hidden" name="origin" value="assignment";
                    button.btn.primary.small type="submit" { "Mark milestone complete" }
                }
            }
        }
    }
}

/// The read-only link card; `link` is set only right after creation.
pub fn share_card(sh: Share, link: &str) -> Markup {
    html! {
        div #share-card.share-card {
            @if !link.is_empty() {
                label { "Your link (shown once; copy it now)" input.share-link type="text" readonly value=(link) aria-label="Share link"; }
            }
            @if sh.active {
                p.small.muted {
                    "A share link is active " @if sh.show_name { "and shows your display name." } @else { "(anonymous)." }
                    " It shows your goal and milestones only: no skills, submissions or chat."
                }
                div.row.wrap {
                    form method="post" action="/roadmap/share" hx-post="/roadmap/share" hx-target="#share-card" hx-swap="outerHTML" { button.btn.ghost.small type="submit" { "New link" } }
                    form method="post" action="/roadmap/share/revoke" hx-post="/roadmap/share/revoke" hx-target="#share-card" hx-swap="outerHTML" { button.btn.ghost.small.danger type="submit" { "Revoke" } }
                }
            } @else {
                form.row.wrap method="post" action="/roadmap/share" hx-post="/roadmap/share" hx-target="#share-card" hx-swap="outerHTML" {
                    label.check { input type="checkbox" name="show_name"; " Show my display name" }
                    button.btn.small type="submit" { "Create share link" }
                }
            }
        }
    }
}

pub fn shared_roadmap(theme: &str, path: &Path, owner: &str) -> Markup {
    let s = path.stats();
    html! {
        (DOCTYPE)
        html lang="en" data-theme=(theme_attr(theme)) {
            head { (head("Shared roadmap", theme)) }
            body.shared-page {
                main.shared-shell {
                    header.shared-head {
                        a.brand href="/" { img.brand-mark src="/static/img/logo.svg" alt="" width="34" height="34"; " " span { strong { "SkillPilot" } " " em { "AI" } } }
                        p.eyebrow { @if owner.is_empty() { "A shared learning roadmap" } @else { (owner) "'s learning roadmap" } }
                        h1 { (path.goal_title) }
                        p.muted { (s.completed) " of " (s.total) " milestones · " (s.percent) "% · version " (path.version) }
                        (meter(s.percent, "roadmap progress"))
                    }
                    ol.shared-steps {
                        @for st in &path.steps {
                            li class=(format!("shared-step {}", st.status.as_str())) {
                                span.tag { (st.status.as_str().replace('_', " ")) }
                                div { strong { (st.title) } p.small.muted { (st.skill_name) " · " (st.from_level) " → " (st.target_level) " · ~" (st.estimated_hours) " h" } }
                            }
                        }
                    }
                    p.small.muted.center { "Read-only view. Progress is tracked and verified in SkillPilot AI; completions require a passing assignment review." }
                }
            }
        }
    }
}

pub struct ProgressData {
    pub path: Option<Path>,
    pub events: Vec<Event>,
    pub evals: Vec<Evaluation>,
    pub history: Vec<Path>,
    pub steps: HashMap<i64, String>,
}

pub fn progress(c: &Chrome, d: &ProgressData) -> Markup {
    layout(
        c,
        html! {
            (page_head("Progress", "Milestones, assessment history and roadmap versions.", html! {}))
            @if let Some(path) = &d.path {
                @let s = path.stats();
                section.grid.g4 {
                    article.card.stat { strong.accent { (s.percent) "%" } small { "complete" } }
                    article.card.stat { strong.ok { (s.completed) } small { "completed" } }
                    article.card.stat { strong { (s.in_progress) } small { "in progress" } }
                    article.card.stat { strong.warn { (s.blocked + s.skipped) } small { "blocked / skipped" } }
                }
                section.grid.g2 {
                    article.card {
                        h2.card-title { "Milestones · v" (path.version) }
                        ul.milestones {
                            @for st in &path.steps {
                                li class=(st.status.as_str()) {
                                    span.status-dot {}
                                    span.grow { (st.title) }
                                    span class=(format!("status {}", st.status.as_str())) { (st.status.label()) }
                                    @if st.completed_at.is_some() { small.muted { (when(st.completed_at)) } }
                                }
                            }
                        }
                        p.small.muted { (s.hours_done) " of " (s.hours_total) " estimated hours completed." }
                    }
                    article.card {
                        h2.card-title { "Assessment history" }
                        @if d.evals.is_empty() { p.muted { "No assignments submitted yet." } }
                        table.table.small {
                            thead { tr { th { "Step" } th { "Score" } th { "Result" } th { "Reviewer" } th { "When" } } }
                            tbody {
                                @for ev in &d.evals {
                                    tr {
                                        td { (d.steps.get(&ev.step_id).map(String::as_str).unwrap_or("step from an earlier roadmap version")) }
                                        td { strong { (ev.score) } }
                                        td { @if ev.passed { span.tag.met { "passed" } } @else { span.tag.partial { "not yet" } } }
                                        td { @if ev.source == SOURCE_LLM { span.tag.ai { "AI" } } @else { span.tag.fallback { "Heuristic" } } }
                                        td.muted { (when(ev.created_at)) }
                                    }
                                }
                            }
                        }
                    }
                }
                section.grid.g2 {
                    article.card {
                        h2.card-title { "Activity log" }
                        @if d.events.is_empty() { p.muted { "No status changes yet." } }
                        (super::pages::events_list(&d.events))
                    }
                    article.card {
                        h2.card-title { "Roadmap versions" }
                        p.small.muted { "Every replan creates a new version. Old versions are never deleted." }
                        table.table.small {
                            thead { tr { th { "Version" } th { "Goal" } th { "Reason" } th { "Changes" } th { "Created" } } }
                            tbody {
                                @for h in &d.history {
                                    tr {
                                        td { "v" (h.version) @if h.status == "active" { " " span.tag.met { "active" } } }
                                        td { (h.goal_title) }
                                        td.muted { (h.reason) }
                                        td.muted { (summary_count(&h.summary)) }
                                        td.muted { (when(Some(h.created_at))) }
                                    }
                                }
                            }
                        }
                    }
                }
            } @else {
                (empty("No roadmap yet", "Generate a roadmap to start tracking progress.", html! { a.btn.primary href="/roadmap" { "Go to roadmap" } }))
            }
        },
    )
}
