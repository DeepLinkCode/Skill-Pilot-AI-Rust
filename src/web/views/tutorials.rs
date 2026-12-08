//! Learning Library tutorials: the overview panel (with its generating, failed and ready
//! states) and the lesson reader with table of contents, progress and quiz.

use std::collections::HashMap;

use maud::{Markup, PreEscaped, html};

use super::layout::*;
use crate::llm::{self, Kind};
use crate::roadmap::Step;
use crate::tutorials::service::{LessonMeta, QuizResult};
use crate::tutorials::{Citation, Lesson, LessonProgress, Tutorial, TutorialSummary};

fn kind_of(s: &str) -> Option<Kind> {
    [Kind::Timeout, Kind::RateLimited, Kind::Unavailable, Kind::Auth, Kind::BadRequest, Kind::InvalidOutput, Kind::Disabled]
        .into_iter()
        .find(|k| k.as_str() == s)
}

/// A safe, fixed explanation for a stored error kind.
pub fn failure_text(kind: &str) -> &'static str {
    match kind {
        "copied" => "The AI's draft repeated its sources too closely, so SkillPilot rejected it.",
        "internal" => "Something went wrong on our side while writing this tutorial.",
        k => llm::user_message(kind_of(k)),
    }
}

fn lesson_url(st: &Step, idx: usize) -> String {
    format!("/library/{}/lessons/{}", st.id, idx + 1)
}

fn panel_url(st: &Step) -> String {
    format!("/library/{}/tutorial", st.id)
}

/// The index badge for a milestone's tutorial.
pub fn summary_tag(s: Option<&TutorialSummary>) -> Markup {
    html! {
        @match s {
            None => {}
            Some(s) if s.status == "generating" => span.tag.milestone title="Being written" { "writing…" },
            Some(s) if s.total > 0 && s.done >= s.total => span.tag.met title="Tutorial finished" { "done" },
            Some(s) if s.total > 0 => span.tag title="Lessons completed" { (s.done) "/" (s.total) },
            Some(_) => span.tag.missing { "failed" },
        }
    }
}

fn chapter_done(t: &Tutorial, ch: usize, prog: &HashMap<usize, LessonProgress>) -> (usize, usize) {
    let ls: Vec<&LessonMeta> = t.lessons.iter().filter(|l| l.chapter == ch).collect();
    (ls.iter().filter(|l| prog.get(&l.idx).is_some_and(LessonProgress::done)).count(), ls.len())
}

fn lesson_icon(m: &LessonMeta, p: Option<&LessonProgress>) -> Markup {
    html! {
        @if p.is_some_and(LessonProgress::done) { span.lesson-icon.done title="Completed" aria-label="Completed" { "\u{2713}" } }
        @else if m.ready() { span.lesson-icon.ready title="Ready to read" aria-label="Ready" { "\u{25cb}" } }
        @else if m.failed() { span.lesson-icon.failed title="Not written" aria-label="Failed" { "!" } }
        @else { span.lesson-icon.pending title="Being written" aria-label="Pending" { "\u{2026}" } }
    }
}

fn source_tag(t: &Tutorial) -> Markup {
    html! {
        @if t.curated() { span.tag.fallback title="Assembled without AI" { "Reading path (no AI)" } }
        @else if !t.model.is_empty() { span.tag.ai title=(t.model) { "AI · " (t.model) } }
        @else { span.tag.ai { "AI" } }
    }
}

fn start_form(st: &Step, label: &str, refresh: bool, primary: bool) -> Markup {
    html! {
        form.tutorial-start method="post" action=(panel_url(st)) hx-post=(panel_url(st)) hx-target="#tutorial" hx-swap="outerHTML" hx-disabled-elt="find button" {
            @if refresh { input type="hidden" name="refresh" value="true"; }
            button.btn.primary[primary].ghost[!primary].small[!primary] type="submit" { (label) }
            span.htmx-indicator.small.muted { "Starting…" }
        }
    }
}

/// The tutorial card on the Learning Library page. Polls itself while a job is running.
pub fn panel(st: &Step, t: Option<&Tutorial>, prog: &HashMap<usize, LessonProgress>, ai_on: bool) -> Markup {
    let Some(t) = t else {
        return html! {
            article #tutorial.card.tutorial {
                h2.card-title { "Tutorial" }
                h3 { "A complete tutorial for " (st.skill_name) " " (st.from_level) " \u{2192} " (st.target_level) }
                p.muted { "Chapters and lessons from fundamentals to your target level, researched from the checked references: step-by-step explanations, code examples, pitfalls and best practices, a hands-on exercise and a quiz in every lesson. Written once, saved, and shared by everyone on this milestone." }
                @if !ai_on { p.small.msg-notice { "No AI provider is configured, so SkillPilot will build a guided reading path from the references instead, clearly labelled." } }
                (start_form(st, "Build the tutorial", false, true))
            }
        };
    };
    let total = t.lessons.len();
    let ready = t.ready_count();
    let polling = t.generating() && t.running;
    html! {
        article #tutorial.card.tutorial
            hx-get=[polling.then(|| panel_url(st))] hx-trigger=[polling.then_some("every 3s")] hx-swap=[polling.then_some("outerHTML")] {
            div.row.between {
                h2.card-title { "Tutorial" }
                @if t.outline.is_some() { (source_tag(t)) }
            }
            @if let Some(o) = &t.outline {
                h3 { (st.skill_name) ": " (st.from_level) " \u{2192} " (st.target_level) }
                @if !t.notice.is_empty() { p.msg-notice { (t.notice) } }
                p { (o.introduction) }
            }
            @if polling {
                div.generating role="status" aria-live="polite" {
                    span.thinking-orb aria-hidden="true" {}
                    div.grow {
                        strong { (if t.stage.is_empty() { "Queued" } else { t.stage.as_str() }) }
                        @if total > 0 {
                            (meter((ready * 100 / total) as i32, "lessons written"))
                            p.small.muted { (ready) " of " (total) " lessons written. You can start reading the finished ones now." }
                        } @else {
                            p.small.muted { "Reading the references and planning chapters. This takes a minute or two." }
                        }
                    }
                }
            } @else if t.stalled() {
                div.alert.warn role="alert" { "Writing was interrupted (the server restarted). Finished lessons are kept." }
                (start_form(st, "Resume writing", false, true))
            } @else if t.status == "failed" && ready == 0 {
                div.alert.error role="alert" { (failure_text(&t.error_kind)) " No lesson could be written, so nothing is shown as finished." }
                (start_form(st, "Try again", false, true))
            }
            @if let Some(o) = &t.outline {
                @if ready > 0 {
                    @let pct = t.percent(prog);
                    div.course-progress {
                        div.row.between { strong { "Your progress" } span.small.muted { (pct) "% · " (t.lessons.iter().filter(|l| prog.get(&l.idx).is_some_and(LessonProgress::done)).count()) " of " (total) " lessons" } }
                        (meter(pct, "tutorial progress"))
                        @if let Some(i) = t.resume_at(prog) {
                            @let started = prog.values().any(|p| p.visited_at.is_some());
                            a.btn.primary href=(lesson_url(st, i)) { (if started { "Continue: " } else { "Start: " }) (t.lessons[i].title) " \u{2192}" }
                        }
                    }
                }
                div.grid.g2 {
                    div { h4.section-title { "You will learn to" } ul.bullets { @for x in &o.objectives { li { (x) } } } }
                    div { h4.section-title { "Before you start" } ul.bullets { @for x in &o.prerequisites { li { (x) } } } }
                }
                h4.section-title { "Contents" }
                (toc(st, t, prog, None))
                @if !t.generating() && t.failed_count() > 0 && ready > 0 {
                    p.small.msg-notice { (t.failed_count()) " lesson(s) could not be written: " (failure_text(&t.error_kind)) }
                    (start_form(st, "Retry missing lessons", false, false))
                }
                @if !t.generating() && t.curated() && ai_on {
                    (start_form(st, "Write it with AI", true, false))
                }
                @if !t.sources.is_empty() { h4.section-title { "Sources" } (citations(&t.sources, &o.further_reading)) }
            }
        }
    }
}

/// Chapters and lessons with per-lesson state and per-chapter progress.
pub fn toc(st: &Step, t: &Tutorial, prog: &HashMap<usize, LessonProgress>, current: Option<usize>) -> Markup {
    let Some(o) = &t.outline else { return html! {} };
    html! {
        ol.toc {
            @for (ci, ch) in o.chapters.iter().enumerate() {
                @let (done, n) = chapter_done(t, ci, prog);
                li.toc-chapter {
                    div.toc-head { span.grow { span.small.muted { "Chapter " (ci + 1) } strong { (ch) } } span.small.muted title="Lessons completed" { (done) "/" (n) } }
                    ol.toc-lessons {
                        @for m in t.lessons.iter().filter(|l| l.chapter == ci) {
                            @let on = current == Some(m.idx);
                            li.on[on] {
                                (lesson_icon(m, prog.get(&m.idx)))
                                @if m.ready() {
                                    a href=(lesson_url(st, m.idx)) aria-current=(if on { "page" } else { "false" }) { (m.idx + 1) ". " (m.title) }
                                    small.muted { (m.minutes()) " min" }
                                } @else {
                                    span.muted { (m.idx + 1) ". " (m.title) }
                                    small.muted { @if m.failed() { "not written" } @else { "writing…" } }
                                }
                            }
                        }
                    }
                }
            }
        }
    }
}

fn citations(cs: &[Citation], first: &[usize]) -> Markup {
    let mut order: Vec<usize> = first.iter().copied().filter(|i| *i < cs.len()).collect();
    order.extend((0..cs.len()).filter(|i| !first.contains(i)));
    html! {
        ul.resources {
            @for i in order {
                @let c = &cs[i];
                li {
                    span class=(format!("kind {}", c.kind)) { (c.kind) }
                    div {
                        a href=(c.url) target="_blank" rel="noopener noreferrer" { (c.title) " \u{2197}" }
                        p.small.muted { (host_of(&c.url)) @if c.read { " · used as research" } @else { " · further reading" } }
                    }
                }
            }
        }
    }
}

pub struct ReaderData<'a> {
    pub step: &'a Step,
    pub tutorial: &'a Tutorial,
    pub idx: usize,
    pub lesson: Option<&'a Lesson>,
    pub model: &'a str,
    pub progress: &'a HashMap<usize, LessonProgress>,
}

/// One lesson with the table of contents, reading progress and next/previous navigation.
pub fn reader(c: &Chrome, d: &ReaderData) -> Markup {
    let t = d.tutorial;
    let st = d.step;
    let m = &t.lessons[d.idx];
    let chapter = t.outline.as_ref().and_then(|o| o.chapters.get(m.chapter)).cloned().unwrap_or_default();
    let prev = (0..d.idx).rev().find(|i| t.lessons[*i].ready());
    let next = (d.idx + 1..t.lessons.len()).find(|i| t.lessons[*i].ready());
    let p = d.progress.get(&d.idx).cloned().unwrap_or_default();
    let pct = t.percent(d.progress);
    layout(
        c,
        html! {
            progress #read-progress.read-progress max="100" value="0" aria-label="Reading progress" {}
            nav.crumbs aria-label="Breadcrumb" {
                a href=(format!("/library?step={}", st.id)) { "Learning Library" } " / " (st.skill_name) " / Chapter " (m.chapter + 1) ": " (chapter)
            }
            section.reader {
                aside.card.reader-toc aria-label="Table of contents" {
                    p.eyebrow { (st.skill_name) " · " (st.from_level) " \u{2192} " (st.target_level) }
                    div.row.between { strong { "Tutorial progress" } span.small.muted { (pct) "%" } }
                    (meter(pct, "tutorial progress"))
                    (toc(st, t, d.progress, Some(d.idx)))
                }
                article.card.lesson #lesson {
                    p.eyebrow { "Lesson " (d.idx + 1) " of " (t.lessons.len()) " · " (m.minutes()) " min read"
                        @if t.curated() { span.tag.fallback { "Reading path (no AI)" } } @else if !d.model.is_empty() { span.tag.ai title=(d.model) { "AI · " (d.model) } } }
                    h1 { (m.title) }
                    @match d.lesson {
                        None => {
                            @if m.failed() {
                                div.alert.error role="alert" { (failure_text(&m.error_kind)) " This lesson is not shown until it is written successfully." }
                                (start_form(st, "Retry missing lessons", false, true))
                            } @else {
                                div.alert.info role="status" { "This lesson is still being written. Finished lessons are listed in the contents." }
                            }
                        }
                        Some(l) => { (lesson_body(st, t, d.idx, l, &p)) }
                    }
                    nav.lesson-nav aria-label="Lessons" {
                        @if let Some(i) = prev { a.btn.ghost href=(lesson_url(st, i)) data-nav="prev" rel="prev" { "\u{2190} " (t.lessons[i].title) } } @else { span {} }
                        @if let Some(i) = next { a.btn.primary href=(lesson_url(st, i)) data-nav="next" rel="next" { (t.lessons[i].title) " \u{2192}" } }
                        @else { a.btn.ghost href=(format!("/library?step={}", st.id)) { "Back to the tutorial overview" } }
                    }
                    p.small.muted.center { "Keyboard: \u{2190} and \u{2192} move between lessons." }
                }
            }
        },
    )
}

fn lesson_body(st: &Step, t: &Tutorial, idx: usize, l: &Lesson, p: &LessonProgress) -> Markup {
    html! {
        div.lesson-intro.md { (md(&l.introduction)) }
        @if !l.objectives.is_empty() {
            div.callout { h2.card-title { "In this lesson" } ul.bullets { @for o in &l.objectives { li { (o) } } } }
        }
        @for (i, s) in l.sections.iter().enumerate() {
            section.lesson-section id=(format!("s{}", i + 1)) {
                h2 { (s.heading) }
                div.md { (md(&s.body)) }
                @if !s.code.trim().is_empty() {
                    div.code-block {
                        div.code-head { span.small.muted { (if s.language.is_empty() { "code" } else { s.language.as_str() }) } button.btn.ghost.small type="button" data-copy="true" { "Copy" } }
                        pre { code.hl data-lang=(s.language.to_ascii_lowercase()) { (PreEscaped(super::highlight::code(&s.code, &s.language))) } }
                    }
                    @if !s.code_explanation.is_empty() { div.md.code-note { (md(&s.code_explanation)) } }
                }
            }
        }
        @if !l.use_cases.is_empty() { h2 { "Where you will use this" } ul.bullets { @for x in &l.use_cases { li.md { (md(x)) } } } }
        div.grid.g2.lesson-lists {
            @if !l.pitfalls.is_empty() { div.callout.warn { h2.card-title { "Common mistakes" } ul.bullets { @for x in &l.pitfalls { li.md { (md(x)) } } } } }
            @if !l.best_practices.is_empty() { div.callout.ok { h2.card-title { "Best practices" } ul.bullets { @for x in &l.best_practices { li.md { (md(x)) } } } } }
        }
        @if !l.exercise.steps.is_empty() {
            section.exercise {
                h2 { "Hands-on exercise: " (l.exercise.title) }
                ol.bullets { @for x in &l.exercise.steps { li.md { (md(x)) } } }
                @if !l.exercise.hint.is_empty() { details { summary { "Hint" } p { (l.exercise.hint) } } }
                p.small { a.link href=(format!("/roadmap#step-{}", st.id)) { "Milestone assignment: " (st.assignment.title) " \u{2192}" } }
            }
        }
        @if !l.quiz.is_empty() { (quiz(st, idx, l, p, None)) }
        h2 { "Summary" }
        div.md { (md(&l.summary)) }
        @if !l.sources.is_empty() {
            h2.card-title { "Sources for this lesson" }
            ul.bullets.small { @for i in &l.sources { @if let Some(c) = t.sources.get(*i) { li { a href=(c.url) target="_blank" rel="noopener noreferrer" { (c.title) " \u{2197}" } " " span.muted { (host_of(&c.url)) } } } } }
        }
        p.small.muted { "Written in original wording from the sources above; links point only to SkillPilot's checked references." }
        (complete_form(st, idx, p.done()))
    }
}

pub fn complete_form(st: &Step, idx: usize, done: bool) -> Markup {
    let url = format!("{}/complete", lesson_url(st, idx));
    html! {
        form #complete.complete-form method="post" action=(url) hx-post=(url) hx-target="#complete" hx-swap="outerHTML" hx-disabled-elt="find button" {
            input type="hidden" name="done" value=(if done { "false" } else { "true" });
            @if done {
                span.tag.met { "\u{2713} Completed" }
                button.btn.ghost.small type="submit" { "Mark as not done" }
            } @else {
                button.btn.primary type="submit" { "Mark lesson complete" }
                span.small.muted { "Counts toward your tutorial and chapter progress." }
            }
        }
    }
}

/// The quiz; after grading it shows each answer with its explanation.
pub fn quiz(st: &Step, idx: usize, l: &Lesson, p: &LessonProgress, result: Option<&QuizResult>) -> Markup {
    let url = format!("{}/quiz", lesson_url(st, idx));
    html! {
        section #quiz.quiz {
            h2 { "Check your understanding" }
            @if let Some(r) = result {
                p.quiz-score { strong { (r.score) " / " (r.total) } " correct" @if r.score == r.total { " \u{2014} well done." } }
            } @else if let (Some(s), Some(n)) = (p.quiz_score, p.quiz_total) {
                p.small.muted { "Last attempt: " (s) " / " (n) "." }
            }
            form method="post" action=(url) hx-post=(url) hx-target="#quiz" hx-swap="outerHTML" hx-disabled-elt="find button[type=submit]" {
                @for (qi, q) in l.quiz.iter().enumerate() {
                    @let a = result.and_then(|r| r.answers.get(qi));
                    fieldset.question.right[a.is_some_and(|a| a.chosen == Some(a.correct))].wrong[a.is_some_and(|a| a.chosen != Some(a.correct))] {
                        legend { (qi + 1) ". " (q.question) }
                        @for (oi, opt) in q.options.iter().enumerate() {
                            @let chosen = a.is_some_and(|a| a.chosen == Some(oi));
                            label.radio-row.correct[a.is_some_and(|a| a.correct == oi)] {
                                input type="radio" name=(format!("q{qi}")) value=(oi) checked[chosen] required;
                                span { (opt) }
                            }
                        }
                        @if let Some(a) = a {
                            p.small { @if a.chosen == Some(a.correct) { span.ok { "Correct. " } } @else { span.bad { "Not quite. " } } (a.explanation) }
                        }
                    }
                }
                div.row {
                    button.btn.primary type="submit" { (if result.is_some() { "Try again" } else { "Check answers" }) }
                    span.htmx-indicator.small.muted { "Checking…" }
                }
            }
        }
    }
}
