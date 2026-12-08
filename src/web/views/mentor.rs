//! AI Mentor, Learning Library, Settings and AI providers pages.

use maud::{Markup, html};

use super::layout::*;
use super::svg;
use crate::agent::{Action, Message, RunStats};
use crate::aisettings::{ChainItem, MAX_CHAIN, ProviderRow};
use crate::library::{Guide, Resource, SOURCE_LLM};
use crate::llm::{FailureMode, ModelInfo, Span};
use crate::profile::Profile;
use crate::roadmap::{Path, Step};

const SWAP: &str = "outerHTML";

pub fn mentor(c: &Chrome, messages: &[Message], next: Option<&Step>) -> Markup {
    let mut sugg =
        vec!["What skills am I missing for my goal?".to_string(), "What should I do next?".into(), "Give me a coding challenge for my next step".into()];
    if let Some(n) = next {
        sugg.push(format!("Why does {} matter for my goal?", n.skill_name));
    }
    sugg.push("Replan my roadmap".into());
    layout(
        c,
        html! {
            (page_head("AI Mentor", "A tool-calling mentor that reads and updates your real profile, gaps and roadmap through validated Rust functions.", html! {
                form method="post" action="/mentor/clear" hx-post="/mentor/clear" hx-target="#chat-log" hx-swap="innerHTML" hx-confirm="Clear this conversation?" {
                    button.btn.ghost.small type="submit" { "Clear chat" }
                }
            }))
            section.mentor {
                div.chat.card {
                    div.chat-mode {
                        (ai_badge(&c.ai))
                        @if !c.ai.configured || c.ai.simulated {
                            span.small.muted { "Replies come from SkillPilot's deterministic fallback and are labelled \u{201c}Fallback\u{201d}. Tools still run for real." }
                        } @else {
                            span.small.muted { "Replies labelled \u{201c}AI\u{201d} come from the configured model. If it fails, you get a labelled fallback." }
                        }
                    }
                    div #chat-log.chat-log {
                        @if messages.is_empty() { div.chat-empty.muted { "Ask about your gaps, request a coding challenge, or paste a solution to evaluate." } }
                        @for m in messages { (chat_message(m)) }
                    }
                    (thinking_bubble())
                    form #chat-form.chat-form method="post" action="/mentor" hx-post="/mentor" hx-target="#chat-log" hx-swap="beforeend"
                        hx-disabled-elt="find button, find textarea" hx-indicator="#thinking" data-chat="true" {
                        textarea name="message" rows="3" maxlength="4000" required placeholder="Ask the mentor… (paste code inside ``` to have it evaluated)" aria-label="Message" {}
                        div.row { button.btn.primary type="submit" { "Send" } span.small.muted { "Enter to send · Shift+Enter for a new line" } }
                    }
                }
                aside.stack {
                    article.card {
                        h2.card-title { "Suggested questions" }
                        div.suggestions {
                            @for q in &sugg {
                                form method="post" action="/mentor" hx-post="/mentor" hx-target="#chat-log" hx-swap="beforeend" hx-indicator="#thinking"
                                    hx-disabled-elt=".suggestions .chip, #chat-form button, #chat-form textarea" data-chat="true" {
                                    input type="hidden" name="message" value=(q);
                                    button.chip type="submit" { (q) }
                                }
                            }
                        }
                    }
                    @if let Some(n) = next {
                        article.card {
                            h2.card-title { "Current milestone" }
                            p { strong { (n.title) } }
                            p.small.muted { (n.assignment.title) }
                            a.link href=(format!("/roadmap#step-{}", n.id)) { "Open on roadmap →" }
                        }
                    }
                    article.card.small {
                        h2.card-title { "How it works" }
                        ol.bullets {
                            li { "Your message and a factual snapshot (profile, goal, roadmap) go to the model." }
                            li { "The model may request typed tools; Rust validates arguments, checks ownership and runs them." }
                            li { "At most a fixed number of tool calls per message; every call is shown below the reply." }
                            li { "If the model fails, SkillPilot answers deterministically with the same tools and says so." }
                        }
                    }
                }
            }
        },
    )
}

pub fn chat_message(m: &Message) -> Markup {
    html! {
        div class=(format!("msg {}", m.role)) {
            div.msg-meta {
                @if m.role == "user" { span { "You" } } @else { span { "Mentor" } (mode_tag(m.mode.as_str())) }
                small.muted { (when(m.created_at)) }
            }
            @if m.role == "assistant" { div.msg-body.md { (md(&m.content)) } } @else { div.msg-body { (m.content) } }
            @if m.role == "assistant" && !m.notice.is_empty() && m.mode == crate::agent::Mode::Fallback { p.msg-notice { (m.notice) } }
            @for a in &m.actions { (action_card(a)) }
            @if !m.trace.is_empty() { (trace_timeline(&m.trace)) }
            @if !m.tools.is_empty() {
                details.tools {
                    summary { (m.tools.len()) " tool call(s): " (m.tools.iter().map(|t| t.name.as_str()).collect::<Vec<_>>().join(", ")) }
                    @for t in &m.tools {
                        @let ok = if t.ok { "ok" } else { "error" };
                        div class=(format!("tool {ok}")) {
                            p { code { (t.name) } " " span.tag { (ok) } " " small.muted { (t.duration_ms) " ms" } }
                            pre { (pretty_json(t.arguments.get())) }
                            @if !t.error.is_empty() {
                                p.small.bad { (t.error) }
                            } @else if let Some(r) = &t.result {
                                details { summary.small { "result" } pre { (pretty_json(r.get())) } }
                            }
                        }
                    }
                }
            }
        }
    }
}

pub fn chat_exchange(user: &Message, reply: &Message) -> Markup {
    html! { (chat_message(user)) (chat_message(reply)) }
}

/// Shown while a mentor request is in flight; app.js fills it with real progress events.
fn thinking_bubble() -> Markup {
    html! {
        div #thinking.thinking.htmx-indicator role="status" aria-live="polite" {
            div.msg.assistant.thinking-msg {
                div.msg-meta { span { "Mentor" } span.thinking-orb aria-hidden="true" {} }
                div.thinking-row {
                    span.dots aria-hidden="true" { i {} i {} i {} }
                    span.thinking-step data-steps="Reading your profile and roadmap…|Deciding which tools to call…|Running validated SkillPilot tools…|Writing your answer…" { "Thinking…" }
                }
                ol.thinking-log aria-label="Agent progress" {}
                div.thinking-bar aria-hidden="true" { span {} }
            }
        }
    }
}

/// Model calls, provider attempts, tools and the fallback of one turn on one time axis.
pub fn trace_timeline(spans: &[Span]) -> Markup {
    html! {
        details.trace {
            summary { "Timeline · " (spans.len()) " steps · " (svg::trace_total(spans)) }
            svg.trace-svg viewBox=(format!("0 0 600 {}", svg::trace_height(spans))) height=(svg::trace_height(spans)) role="img" aria-label="Turn timeline" {
                @for r in svg::trace_rows(spans) {
                    g class=(r.class) {
                        title { (r.title) }
                        text.trace-label x="4" y=(r.text_y) { (r.label) }
                        rect.trace-bar x=(r.x) y=(r.y) width=(r.w) height="14" rx="3" {}
                        text.trace-dur x="596" y=(r.text_y) text-anchor="end" { (r.duration) }
                    }
                }
            }
            p.small.muted { "Hover a bar for details. Red bars failed; only error kinds are recorded, never prompts or keys." }
        }
    }
}

fn proposal_label(s: &str) -> &'static str {
    match s {
        "pending" => "Needs your approval",
        "approved" => "Approved",
        "rejected" => "Rejected",
        "failed" => "Failed",
        _ => "Expired",
    }
}

pub fn action_card(a: &Action) -> Markup {
    html! {
        div id=(format!("action-{}", a.id)) class=(format!("action-card action-{}", a.status)) {
            p.action-title { span.tag { (proposal_label(&a.status)) } " " (a.summary) }
            @if a.status == "pending" {
                p.small.muted { "The mentor proposed this change. Nothing happens until you approve it." }
                div.row {
                    form method="post" action=(format!("/mentor/actions/{}/approve", a.id)) hx-post=(format!("/mentor/actions/{}/approve", a.id)) hx-target=(format!("#action-{}", a.id)) hx-swap="outerHTML" {
                        button.btn.primary.small type="submit" { "Approve" }
                    }
                    form method="post" action=(format!("/mentor/actions/{}/reject", a.id)) hx-post=(format!("/mentor/actions/{}/reject", a.id)) hx-target=(format!("#action-{}", a.id)) hx-swap="outerHTML" {
                        button.btn.ghost.small type="submit" { "Reject" }
                    }
                }
            } @else if !a.error.is_empty() {
                p.small.bad { (a.error) }
            } @else if a.status == "approved" {
                p.small.muted { "Applied through the same validated tool as any other change. " a.link href="/roadmap" { "Open roadmap →" } }
            }
        }
    }
}

// ---- Learning Library ----

pub struct LibraryItem {
    pub step: Step,
    pub resources: Vec<Resource>,
    pub from_category: String,
    pub tutorial: Option<crate::tutorials::TutorialSummary>,
}

pub struct LibrarySelection<'a> {
    pub tutorial: Option<&'a crate::tutorials::Tutorial>,
    pub progress: &'a std::collections::HashMap<usize, crate::tutorials::LessonProgress>,
    pub ai_on: bool,
}

pub fn library(c: &Chrome, path: Option<&Path>, items: &[LibraryItem], selected: Option<usize>, sel: &LibrarySelection) -> Markup {
    layout(
        c,
        html! {
            (page_head("Learning Library", "A complete tutorial for every milestone on your roadmap: chapters and lessons from fundamentals to your target level, researched from checked references.", html! {}))
            @if path.is_none() {
                (empty("No roadmap yet", "Generate a roadmap and your library fills with references for each milestone.", html! { a.btn.primary href="/roadmap" { "Open roadmap" } }))
            } @else {
                section.library {
                    nav.card.library-index aria-label="Milestones" {
                        h2.card-title { "Your milestones" }
                        ol {
                            @for (i, it) in items.iter().enumerate() {
                                @let on = selected == Some(i);
                                li {
                                    a.lib-item.on[on] href=(format!("/library?step={}", it.step.id)) aria-current=(if on { "page" } else { "false" }) {
                                        span.step-pos.small { (it.step.position) }
                                        span.grow { strong { (it.step.skill_name) } small.muted { (it.step.from_level) " → " (it.step.target_level) " · " (it.resources.len()) " refs" } }
                                        span class=(format!("dot-status {}", it.step.status.as_str())) title=(it.step.status.label()) {}
                                        (super::tutorials::summary_tag(it.tutorial.as_ref()))
                                    }
                                }
                            }
                        }
                    }
                    @if let Some(it) = selected.and_then(|i| items.get(i)) {
                        div.stack {
                            article.card {
                                p.eyebrow { "Milestone " (it.step.position) " · " (it.step.status.label()) }
                                h2 { (it.step.title) }
                                p.muted { (it.step.description) }
                                p.small { a.link href=(format!("/roadmap#step-{}", it.step.id)) { "Assignment: " (it.step.assignment.title) " →" } }
                            }
                            (super::tutorials::panel(&it.step, sel.tutorial, sel.progress, sel.ai_on))
                            details.card.refs {
                                summary { "Checked references (" (it.resources.len()) ")" }
                                @if !it.from_category.is_empty() { p.small.muted { "No references specific to " (it.step.skill_name) " yet; showing " (it.from_category) " references." } }
                                (resource_list(&it.resources))
                            }
                        }
                    }
                }
            }
        },
    )
}

fn resource_list(rs: &[Resource]) -> Markup {
    html! {
        @if rs.is_empty() {
            p.small.muted { "No curated references for this skill yet. Ask the AI Mentor for a starting point." }
        } @else {
            ul.resources {
                @for r in rs {
                    li {
                        span class=(format!("kind {}", r.kind)) { (r.kind) }
                        div {
                            a href=(r.url) target="_blank" rel="noopener noreferrer" { (r.title) " \u{2197}" }
                            p.small.muted { (r.note) " · " (host_of(&r.url)) }
                        }
                    }
                }
            }
        }
    }
}

fn bullets(title: &str, xs: &[String], ordered: bool) -> Markup {
    html! {
        h3.section-title { (title) }
        @if ordered { ol.bullets { @for x in xs { li { (x) } } } } @else { ul.bullets { @for x in xs { li { (x) } } } }
    }
}

pub fn guide_panel(st: &Step, g: Option<&Guide>) -> Markup {
    html! {
        article #guide.card.guide {
            div.row.between {
                h2.card-title { "Study guide" }
                @if let Some(g) = g {
                    @if g.source == SOURCE_LLM { span.tag.ai title=(g.model) { "AI · " (g.model) } } @else { span.tag.fallback { "Curated (no AI)" } }
                }
            }
            @if let Some(g) = g {
                @if !g.notice.is_empty() { p.msg-notice { (g.notice) } }
                p { (g.overview) }
                div.grid.g2 { div { (bullets("Key concepts", &g.concepts, false)) } div { (bullets("Study plan", &g.plan, true)) } }
                @if !g.pitfalls.is_empty() { (bullets("Watch out for", &g.pitfalls, false)) }
                @if !g.practice.is_empty() { h3.section-title { "Warm-up exercise" } p { (g.practice) } }
                @if !g.resources.is_empty() {
                    h3.section-title { "Read in this order" }
                    ol.bullets { @for r in &g.resources { li { a href=(r.url) target="_blank" rel="noopener noreferrer" { (r.title) " \u{2197}" } } } }
                }
                p.small.muted { "Saved " (when(g.created_at)) ". Links come only from SkillPilot's checked list, never from the model." }
                (guide_button(st, "Rewrite guide", true))
            } @else {
                p.muted { "A short plan for this milestone: key concepts, an ordered study path through the references above, common pitfalls and a warm-up exercise. Saved so you can return to it any time." }
                (guide_button(st, "Write my study guide", false))
            }
        }
    }
}

fn guide_button(st: &Step, label: &str, refresh: bool) -> Markup {
    html! {
        form method="post" action=(format!("/library/{}/guide", st.id)) hx-post=(format!("/library/{}/guide", st.id)) hx-target="#guide" hx-swap="outerHTML" hx-disabled-elt="find button" {
            @if refresh { input type="hidden" name="refresh" value="true"; }
            button.btn.primary[!refresh].ghost[refresh].small[refresh] type="submit" { (label) }
            span.htmx-indicator.small.muted { "Writing your guide…" }
        }
    }
}

// ---- Settings ----

pub fn settings(c: &Chrome, p: &Profile, stats: &RunStats, config: &[(&str, String)]) -> Markup {
    layout(
        c,
        html! {
            (page_head("Settings", "AI provider status, failure simulation and profile data.", html! {}))
            section.grid.g2 {
                article.card {
                    div.row.between { h2.card-title { "AI provider" } a.btn.small href="/settings/ai" { "Manage providers →" } }
                    dl.kv { @for (k, v) in config { dt { (k) } dd { (v) } } }
                    @if !c.ai.configured {
                        p.alert.info.small {
                            "No LLM is configured, so the mentor and evaluator use SkillPilot's deterministic fallback. Set "
                            code { "LLM_PROVIDER=openai-compatible" } ", " code { "LLM_BASE_URL" } ", " code { "LLM_MODEL" } " and (optionally) " code { "LLM_API_KEY" }
                            " and restart, or add a provider under Manage providers."
                        }
                    }
                    h3.section-title { "Your mentor runs" }
                    dl.kv {
                        dt { "Total runs" } dd { (stats.total) }
                        dt { "AI replies" } dd { (stats.llm) }
                        dt { "Fallback replies" } dd { (stats.fallback) }
                        dt { "Tool calls" } dd { (stats.tool_calls) }
                        dt { "Last error" } dd.small { @if stats.last_error.is_empty() { "none" } @else { (stats.last_error) } }
                    }
                }
                article.card {
                    h2.card-title { "Failure lab" }
                    p.small.muted {
                        "Replace the LLM with a provider that fails in a chosen way, so the real error path runs: classification, a plain-language notice, "
                        "the deterministic fallback and the \u{201c}Fallback\u{201d} label. Only affects your profile; the evaluator falls back to the heuristic check."
                    }
                    form.failure-lab method="post" action="/settings/simulate" hx-post="/settings/simulate" hx-target="#main" hx-select="#main" hx-swap=(SWAP) {
                        fieldset {
                            legend.sr-only { "Simulated failure" }
                            (failure_option("none", "Off (real provider)", c.ai.failure_mode.is_empty()))
                            @for m in FailureMode::ALL { (failure_option(m.as_str(), m.label(), c.ai.failure_mode == m.as_str())) }
                        }
                        button.btn.primary type="submit" { "Apply" }
                    }
                    @if c.ai.simulated { p.alert.warn.small { "Simulating " strong { (c.ai.failure_label) } ". Ask the mentor anything to watch it recover." } }
                }
            }
            section.grid.g2 {
                article.card {
                    h2.card-title { "Account" }
                    dl.kv {
                        dt { "Name" } dd { (p.display_name) }
                        @if !c.email.is_empty() { dt { "Signed in as" } dd { (c.email) } }
                        dt { "Account type" } dd { @if p.is_demo { span.tag.fallback { "Demo · synthetic data" } } @else { span.tag.met { "Personal" } } }
                    }
                    div.row {
                        form method="post" action="/logout" hx-boost="false" { button.btn type="submit" { "Sign out" } }
                        @if p.is_demo {
                            form method="post" action="/settings/demo-reset" hx-boost="false" hx-confirm="Start over with a fresh demo profile? The current one is archived, not deleted." {
                                button.btn.ghost type="submit" { "Reset demo profile" }
                            }
                        }
                    }
                    h3.section-title { "Appearance" }
                    p.small.muted { "System follows your operating system's light or dark setting. Saved to your account." }
                    (theme_switch(&p.theme))
                }
                article.card.danger-zone {
                    h2.card-title { "Delete my data" }
                    p.small.muted { "Permanently deletes your profile, skills, goals, every roadmap version, progress, assessments and mentor history. This cannot be undone." }
                    form.form method="post" action="/profile/delete" hx-boost="false" {
                        label { "Type DELETE to confirm" input name="confirm" autocomplete="off" required pattern="DELETE" aria-describedby="delete-help"; }
                        small #delete-help.muted { "You will be signed out afterwards." }
                        div { button.btn.danger type="submit" { "Delete my data permanently" } }
                    }
                }
            }
        },
    )
}

fn failure_option(value: &str, label: &str, checked: bool) -> Markup {
    html! { label.radio-row { input type="radio" name="mode" value=(value) checked[checked]; span { (label) } } }
}

// ---- AI providers ----

pub struct AiSettingsData {
    pub admin: bool,
    pub stored: bool,
    pub providers: Vec<ProviderRow>,
    pub chain: Vec<ChainItem>,
    pub env_model: String,
    pub env_fallbacks: String,
}

fn api_label(api: &str) -> &'static str {
    if api == "anthropic" { "Anthropic" } else { "OpenAI-compatible" }
}

pub fn ai_settings(c: &Chrome, d: &AiSettingsData) -> Markup {
    layout(
        c,
        html! {
            (page_head("AI providers", "Choose the models the mentor, evaluator and study guides use, with fallbacks across providers.", html! { a.btn.ghost.small href="/settings" { "← Settings" } }))
            section.grid.g2 {
                article.card {
                    h2.card-title { "Model chain" }
                    @if d.stored {
                        p.small.muted { "Requests go to the primary model; if it is down, overloaded, rate-limited or rejects the key, the next model is tried, on any provider. Bad requests stop the chain and the labelled deterministic fallback answers." }
                    } @else {
                        p.alert.info.small { "No chain saved yet, so the server's environment settings apply: " strong { (d.env_model) } " with fallbacks " (d.env_fallbacks) ". Add a provider and save a chain to manage it here." }
                    }
                    @if !d.admin {
                        ol.bullets { @for it in &d.chain { li { strong { (it.model) } " " span.muted { "on " (it.provider) } } } }
                        p.small.muted { "Only administrators can change providers and models." }
                    } @else if d.providers.is_empty() {
                        p.muted { "No providers yet: add one on the right, then choose its models here." }
                    } @else {
                        form.chain-form method="post" action="/settings/ai/chain" hx-post="/settings/ai/chain" hx-target="#main" hx-select="#main" hx-swap=(SWAP) {
                            @for i in 0..MAX_CHAIN { (chain_row(i, &d.providers, d.chain.get(i))) }
                            div.row { button.btn.primary type="submit" { "Save chain" } span.small.muted { "Leave a model empty to skip that slot." } }
                        }
                        h3.section-title { "Test a model" }
                        form.row.wrap.test-form method="post" action="/settings/ai/test" hx-post="/settings/ai/test" hx-target="#test-result" hx-swap="innerHTML" hx-disabled-elt="find button" {
                            select name="provider_id" aria-label="Provider" { @for p in &d.providers { option value=(p.id) { (p.name) } } }
                            input name="model" placeholder="model id" aria-label="Model" list=(format!("models-{}", d.providers[0].id)) value=(d.chain.first().map(|c| c.model.as_str()).unwrap_or(""));
                            button.btn.small type="submit" { "Send test" }
                            span.htmx-indicator.small.muted { "Calling…" }
                        }
                        div #test-result {}
                    }
                }
                article.card {
                    h2.card-title { "Providers" }
                    @if d.providers.is_empty() { p.muted.small { "None yet." } }
                    @for p in &d.providers {
                        div.provider-card {
                            div.row.between {
                                div {
                                    strong { (p.name) } " " span.tag { (api_label(&p.api)) }
                                    p.small.muted.mono { (p.base_url) }
                                    p.small.muted { @if p.has_key { "API key " (p.key_hint) " · encrypted at rest" } @else { "No API key" } }
                                }
                            }
                            @if d.admin {
                                div.row.wrap {
                                    form method="post" action=(format!("/settings/ai/providers/{}/models", p.id)) hx-post=(format!("/settings/ai/providers/{}/models", p.id))
                                        hx-target=(format!("#models-wrap-{}", p.id)) hx-swap="innerHTML" hx-disabled-elt="find button" {
                                        button.btn.small type="submit" { "Fetch models" }
                                        span.htmx-indicator.small.muted { "Fetching…" }
                                    }
                                    details.inline-edit { summary.btn.ghost.small { "Edit" } (provider_form(Some(p))) }
                                    form method="post" action=(format!("/settings/ai/providers/{}/delete", p.id)) hx-post=(format!("/settings/ai/providers/{}/delete", p.id))
                                        hx-target="#main" hx-select="#main" hx-swap=(SWAP) hx-confirm=(format!("Remove {} and its chain entries?", p.name)) {
                                        button.btn.ghost.small.danger type="submit" { "Remove" }
                                    }
                                }
                            }
                            div id=(format!("models-wrap-{}", p.id)) { datalist id=(format!("models-{}", p.id)) data-empty="Click “Fetch models” on this provider to list its models, or type a model id." {} }
                        }
                    }
                    @if d.admin { h3.section-title { "Add a provider" } (provider_form(None)) }
                }
            }
        },
    )
}

fn chain_row(i: usize, providers: &[ProviderRow], cur: Option<&ChainItem>) -> Markup {
    let cur_id = cur.map(|c| c.provider_id).unwrap_or(0);
    let list_id = if cur_id != 0 { cur_id } else { providers.first().map(|p| p.id).unwrap_or(0) };
    html! {
        div.chain-row {
            span.chain-pos { @if i == 0 { "Primary" } @else { "Fallback " (i) } }
            select name=(format!("provider_{i}")) aria-label=(format!("Provider for slot {}", i + 1)) data-model-list=(format!("model_{i}")) {
                @if i > 0 { option value="" { "—" } }
                @for p in providers { option value=(p.id) selected[p.id == cur_id] { (p.name) } }
            }
            input id=(format!("model_{i}")) name=(format!("model_{i}")) value=(cur.map(|c| c.model.as_str()).unwrap_or("")) placeholder="model id, e.g. gemini-3.5-flash-lite"
                list=(format!("models-{list_id}")) autocomplete="off" aria-label=(format!("Model for slot {}", i + 1));
        }
    }
}

fn provider_form(p: Option<&ProviderRow>) -> Markup {
    let api = p.map(|p| p.api.as_str()).unwrap_or("openai");
    html! {
        form.form.provider-form method="post" action="/settings/ai/providers" hx-post="/settings/ai/providers" hx-target="#main" hx-select="#main" hx-swap=(SWAP) {
            @if let Some(p) = p { input type="hidden" name="id" value=(p.id); }
            div.row {
                label { "Name" input name="name" value=(p.map(|p| p.name.as_str()).unwrap_or("")) required maxlength="60" placeholder="e.g. Omniroute"; }
                label { "API" select name="api" {
                    option value="openai" selected[api == "openai"] { "OpenAI-compatible" }
                    option value="anthropic" selected[api == "anthropic"] { "Anthropic" }
                } }
            }
            label { "Base URL" input name="base_url" value=(p.map(|p| p.base_url.as_str()).unwrap_or("")) required placeholder="https://api.openai.com/v1" inputmode="url"; }
            label { "API key" input name="api_key" type="password" autocomplete="off"
                placeholder=(match p { Some(p) if p.has_key => format!("Leave empty to keep {}", p.key_hint), _ => "sk-…  (stored encrypted, never shown again)".into() }); }
            @if p.is_some_and(|p| p.has_key) { label.check { input type="checkbox" name="clear_key"; " Remove the stored key" } }
            button.btn.primary.small type="submit" { @if p.is_some() { "Save changes" } @else { "Add provider" } }
            p.small.muted {
                "Examples: OpenAI " code { "https://api.openai.com/v1" } ", Gemini " code { "https://generativelanguage.googleapis.com/v1beta/openai" }
                ", Anthropic " code { "https://api.anthropic.com/v1" } ", local Ollama " code { "http://localhost:11434/v1" } "."
            }
        }
    }
}

pub fn model_list(provider_id: i64, models: &[ModelInfo], err: &str) -> Markup {
    html! {
        datalist id=(format!("models-{provider_id}")) { @for m in models { option value=(m.id) { @if m.name != m.id { (m.name) } } } }
        @if !err.is_empty() {
            p.small.bad { (err) }
        } @else {
            details.model-list {
                summary.small { (models.len()) " models available · click a model field to pick one" }
                ul.small.mono { @for m in models { li { (m.id) @if !m.tools { " " span.tag title="The provider reports no tool calling; the mentor needs tools" { "no tools" } } } } }
            }
        }
    }
}

pub fn test_panel(model: &str, took: &str, reply: &str, err: &str) -> Markup {
    html! {
        @if !err.is_empty() {
            p.alert.error.small { strong { (model) } " failed after " (took) ": " (err) }
        } @else {
            p.alert.info.small { strong { (model) } " answered in " (took) ": \u{201c}" (reply) "\u{201d}" }
        }
    }
}
