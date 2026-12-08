//! Tutorial content: outline and lesson shapes, strict validation of model output, the copy check
//! against source pages, prompts, and the deterministic (no-AI) reading guide.

use std::collections::HashSet;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::sync::LazyLock;

use regex::Regex;
use serde::{Deserialize, Serialize};

use super::research::SourcePage;
use super::{Citation, MAX_LESSONS, MIN_LESSONS, Subject};
use crate::assignments::strip_fence;
use crate::skills::Level;

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct LessonPlan {
    pub chapter: usize,
    pub title: String,
    pub summary: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Outline {
    pub introduction: String,
    pub objectives: Vec<String>,
    pub prerequisites: Vec<String>,
    pub chapters: Vec<String>,
    pub lessons: Vec<LessonPlan>,
    /// Indexes into the tutorial's citations, best first.
    pub further_reading: Vec<usize>,
}

impl Outline {
    /// Lessons of chapter `ch` with their tutorial-wide index.
    pub fn chapter_lessons(&self, ch: usize) -> impl Iterator<Item = (usize, &LessonPlan)> {
        self.lessons.iter().enumerate().filter(move |(_, l)| l.chapter == ch)
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Section {
    pub heading: String,
    /// Markdown subset (see `web::views::markdown`); links are limited to cited sources.
    pub body: String,
    #[serde(default)]
    pub code: String,
    #[serde(default)]
    pub language: String,
    #[serde(default)]
    pub code_explanation: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Exercise {
    pub title: String,
    pub steps: Vec<String>,
    #[serde(default)]
    pub hint: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Question {
    pub question: String,
    pub options: Vec<String>,
    /// Zero-based index of the correct option; graded on the server only.
    pub answer: usize,
    #[serde(default)]
    pub explanation: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Lesson {
    pub introduction: String,
    pub objectives: Vec<String>,
    pub sections: Vec<Section>,
    pub use_cases: Vec<String>,
    pub pitfalls: Vec<String>,
    pub best_practices: Vec<String>,
    pub exercise: Exercise,
    pub quiz: Vec<Question>,
    pub summary: String,
    /// Indexes into the tutorial's citations.
    pub sources: Vec<usize>,
}

impl Lesson {
    /// Explanatory text, excluding code, for word counts and the copy check.
    pub fn prose(&self) -> Vec<&str> {
        let mut v = vec![self.introduction.as_str(), self.summary.as_str()];
        for s in &self.sections {
            v.push(&s.body);
            v.push(&s.code_explanation);
        }
        v.extend(self.use_cases.iter().chain(&self.pitfalls).chain(&self.best_practices).chain(&self.exercise.steps).map(String::as_str));
        v
    }

    pub fn words(&self) -> usize {
        self.prose().iter().map(|s| s.split_whitespace().count()).sum::<usize>() + self.sections.iter().map(|s| s.code.lines().count()).sum::<usize>()
    }
}

// ---- cleaning ----

static MD_LINK: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\[([^\[\]]{1,200})\]\(([^()\s]{1,500})\)").expect("regex"));
static BARE_URL: LazyLock<Regex> = LazyLock::new(|| Regex::new(r#"https?://[^\s()\[\]<>"]+"#).expect("regex"));
static CITE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\[(\d{1,2})\](\(?)").expect("regex"));

fn clip(s: &str, n: usize) -> String {
    let s = s.trim();
    if s.chars().count() > n { s.chars().take(n - 1).collect::<String>() + "…" } else { s.to_string() }
}

/// Keeps links only to cited URLs, turns `[n]` into a link to citation n and drops other URLs,
/// so model text can never link anywhere SkillPilot has not vetted.
pub fn clean_text(s: &str, cites: &[Citation], max: usize) -> String {
    let allowed = |u: &str| cites.iter().any(|c| c.url == u);
    let s = clip(s, max);
    let mut keep: Vec<String> = Vec::new();
    let s = MD_LINK.replace_all(&s, |c: &regex::Captures| {
        if allowed(&c[2]) {
            keep.push(c[0].to_string());
            format!("\u{0}{}\u{0}", keep.len() - 1)
        } else {
            c[1].to_string()
        }
    });
    let s = BARE_URL.replace_all(&s, |c: &regex::Captures| if allowed(&c[0]) { c[0].to_string() } else { String::new() });
    let s = CITE.replace_all(&s, |c: &regex::Captures| {
        if !c[2].is_empty() {
            return c[0].to_string();
        }
        let n: usize = c[1].parse().unwrap_or(0);
        match n.checked_sub(1).and_then(|i| cites.get(i)) {
            Some(ct) => format!("[{}]({})", ct.title.replace(['[', ']'], ""), ct.url),
            None => String::new(),
        }
    });
    let mut out = s.into_owned();
    for (i, l) in keep.iter().enumerate() {
        out = out.replace(&format!("\u{0}{i}\u{0}"), l);
    }
    out.replace('\u{0}', "").trim().to_string()
}

fn clean_list(xs: Vec<String>, cites: &[Citation], n: usize) -> Vec<String> {
    xs.into_iter().map(|x| clean_text(&x, cites, 400)).filter(|x| !x.is_empty()).take(n).collect()
}

fn refs(ns: Vec<i64>, cites: &[Citation]) -> Vec<usize> {
    let mut seen = HashSet::new();
    ns.into_iter().filter(|n| *n >= 1 && (*n as usize) <= cites.len()).map(|n| n as usize - 1).filter(|i| seen.insert(*i)).collect()
}

fn language(s: &str) -> String {
    s.trim().to_lowercase().chars().filter(|c| c.is_ascii_alphanumeric() || *c == '+' || *c == '#').take(20).collect()
}

// ---- parsing ----

/// Validates a model outline: 2–6 chapters, `MIN_LESSONS`..`MAX_LESSONS` lessons in total (extra
/// lessons are dropped), an introduction and at least three objectives.
pub fn parse_outline(raw: &str, cites: &[Citation]) -> Result<Outline, String> {
    #[derive(Deserialize)]
    struct L {
        #[serde(default)]
        title: String,
        #[serde(default)]
        summary: String,
    }
    #[derive(Deserialize)]
    struct C {
        #[serde(default)]
        title: String,
        #[serde(default)]
        lessons: Vec<L>,
    }
    #[derive(Deserialize)]
    struct W {
        #[serde(default)]
        introduction: String,
        #[serde(default)]
        objectives: Vec<String>,
        #[serde(default)]
        prerequisites: Vec<String>,
        #[serde(default)]
        chapters: Vec<C>,
        #[serde(default)]
        further_reading: Vec<i64>,
    }
    let w: W = serde_json::from_str(strip_fence(raw)).map_err(|e| format!("outline is not valid JSON: {e}"))?;
    let mut o = Outline {
        introduction: clean_text(&w.introduction, cites, 1500),
        objectives: clean_list(w.objectives, cites, 8),
        prerequisites: clean_list(w.prerequisites, cites, 8),
        further_reading: refs(w.further_reading, cites),
        ..Default::default()
    };
    for c in w.chapters.into_iter().take(6) {
        let title = clip(&c.title, 120);
        let lessons: Vec<L> = c.lessons.into_iter().filter(|l| !l.title.trim().is_empty()).collect();
        if title.is_empty() || lessons.is_empty() {
            continue;
        }
        let ch = o.chapters.len();
        o.chapters.push(title);
        for l in lessons {
            if o.lessons.len() < MAX_LESSONS {
                o.lessons.push(LessonPlan { chapter: ch, title: clip(&l.title, 120), summary: clean_text(&l.summary, cites, 400) });
            }
        }
    }
    o.chapters.truncate(o.lessons.last().map(|l| l.chapter + 1).unwrap_or(0));
    if o.introduction.is_empty() || o.objectives.len() < 3 {
        return Err("outline is missing its introduction or objectives".into());
    }
    if o.chapters.len() < 2 || o.lessons.len() < MIN_LESSONS {
        return Err(format!("outline needs at least 2 chapters and {MIN_LESSONS} lessons"));
    }
    Ok(o)
}

/// Validates a model lesson. Rejects thin content (fewer than 3 substantial sections or 450
/// words of explanation), and keeps only well-formed quiz questions (at least 3 needed).
pub fn parse_lesson(raw: &str, cites: &[Citation]) -> Result<Lesson, String> {
    #[derive(Deserialize)]
    struct S {
        #[serde(default)]
        heading: String,
        #[serde(default)]
        body: String,
        #[serde(default)]
        code: String,
        #[serde(default)]
        language: String,
        #[serde(default)]
        code_explanation: String,
    }
    #[derive(Deserialize, Default)]
    struct E {
        #[serde(default)]
        title: String,
        #[serde(default)]
        steps: Vec<String>,
        #[serde(default)]
        hint: String,
    }
    #[derive(Deserialize)]
    struct Q {
        #[serde(default)]
        question: String,
        #[serde(default)]
        options: Vec<String>,
        answer: Option<i64>,
        #[serde(default)]
        explanation: String,
    }
    #[derive(Deserialize)]
    struct W {
        #[serde(default)]
        introduction: String,
        #[serde(default)]
        objectives: Vec<String>,
        #[serde(default)]
        sections: Vec<S>,
        #[serde(default)]
        use_cases: Vec<String>,
        #[serde(default)]
        pitfalls: Vec<String>,
        #[serde(default)]
        best_practices: Vec<String>,
        #[serde(default)]
        exercise: E,
        #[serde(default)]
        quiz: Vec<Q>,
        #[serde(default)]
        summary: String,
        #[serde(default)]
        sources: Vec<i64>,
    }
    let w: W = serde_json::from_str(strip_fence(raw)).map_err(|e| format!("lesson is not valid JSON: {e}"))?;
    let sections: Vec<Section> = w
        .sections
        .into_iter()
        .take(8)
        .map(|s| Section {
            heading: clip(&s.heading, 120),
            body: clean_text(&s.body, cites, 5000),
            code: clip(&s.code.replace("\r\n", "\n"), 5000),
            language: language(&s.language),
            code_explanation: clean_text(&s.code_explanation, cites, 1500),
        })
        .filter(|s| !s.heading.is_empty() && s.body.chars().count() >= 120)
        .collect();
    let mut quiz = Vec::new();
    for q in w.quiz.into_iter().take(6) {
        let options: Vec<String> = q.options.iter().map(|o| clip(o, 200)).filter(|o| !o.is_empty()).collect();
        let unique: HashSet<&String> = options.iter().collect();
        let answer = q.answer.filter(|a| *a >= 0 && (*a as usize) < options.len());
        if q.question.trim().is_empty()
            || !(2..=5).contains(&options.len())
            || unique.len() != options.len()
            || answer.is_none()
            || options.len() != q.options.len()
        {
            continue;
        }
        quiz.push(Question {
            question: clip(&q.question, 300),
            options,
            answer: answer.unwrap_or(0) as usize,
            explanation: clean_text(&q.explanation, cites, 500),
        });
    }
    let l = Lesson {
        introduction: clean_text(&w.introduction, cites, 1500),
        objectives: clean_list(w.objectives, cites, 6),
        sections,
        use_cases: clean_list(w.use_cases, cites, 6),
        pitfalls: clean_list(w.pitfalls, cites, 8),
        best_practices: clean_list(w.best_practices, cites, 8),
        exercise: Exercise {
            title: clip(&w.exercise.title, 160),
            steps: clean_list(w.exercise.steps, cites, 10),
            hint: clean_text(&w.exercise.hint, cites, 500),
        },
        quiz,
        summary: clean_text(&w.summary, cites, 1500),
        sources: refs(w.sources, cites),
    };
    if l.introduction.is_empty() || l.summary.is_empty() {
        return Err("lesson is missing its introduction or summary".into());
    }
    if l.sections.len() < 3 {
        return Err("lesson needs at least 3 substantial sections".into());
    }
    let words: usize = l.prose().iter().map(|s| s.split_whitespace().count()).sum();
    if words < 450 {
        return Err(format!("lesson is too thin ({words} words of explanation)"));
    }
    if l.exercise.steps.is_empty() || l.pitfalls.is_empty() || l.best_practices.is_empty() || l.use_cases.is_empty() {
        return Err("lesson is missing its exercise, use cases, pitfalls or best practices".into());
    }
    if l.quiz.len() < 3 {
        return Err("lesson needs at least 3 valid quiz questions".into());
    }
    Ok(l)
}

// ---- copy check ----

const SHINGLE: usize = 8;

fn norm_words(s: &str) -> Vec<String> {
    s.split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty()).map(str::to_lowercase).collect()
}

fn shingle_hash(ws: &[String]) -> u64 {
    let mut h = DefaultHasher::new();
    ws.hash(&mut h);
    h.finish()
}

/// Share (0–100) of the lesson's explanatory sentences that repeat an 8-word run from a source
/// page. Code is excluded: short API snippets legitimately look alike.
pub fn copied_pct(lesson: &Lesson, pages: &[SourcePage]) -> i32 {
    let mut seen = HashSet::new();
    for p in pages {
        let ws = norm_words(&p.body);
        for w in ws.windows(SHINGLE) {
            seen.insert(shingle_hash(w));
        }
    }
    let (mut total, mut copied) = (0usize, 0usize);
    for text in lesson.prose() {
        for sentence in text.split(['.', '!', '?', '\n']) {
            let ws = norm_words(sentence);
            if ws.len() < SHINGLE {
                continue;
            }
            total += 1;
            if ws.windows(SHINGLE).any(|w| seen.contains(&shingle_hash(w))) {
                copied += 1;
            }
        }
    }
    (copied * 100).checked_div(total).unwrap_or(0) as i32
}

// ---- prompts ----

pub const OUTLINE_PROMPT: &str = "You are SkillPilot's curriculum designer. Plan ONE complete tutorial that takes a developer through a skill across the given level span, from fundamentals to the target level.
Use the numbered references as research input; cite them only by number. Do not invent facts about the learner.
Reply with ONLY a JSON object of this exact shape:
{\"introduction\": <string, 2-4 sentences>, \"objectives\": [<string>], \"prerequisites\": [<string>], \"chapters\": [{\"title\": <string>, \"lessons\": [{\"title\": <string>, \"summary\": <string, one sentence>}]}], \"further_reading\": [<integer reference number>]}
objectives: 4-7 measurable outcomes. prerequisites: 2-5 items the learner should already know.
chapters: 3-5 chapters ordered from fundamentals to advanced, 6-10 lessons in total, each lesson a focused topic that can be taught in 10-20 minutes.
Depth must match the level span: do not re-teach basics the learner already has at their current level.";

pub const LESSON_PROMPT: &str = "You are SkillPilot's technical writer. Write ONE lesson of a tutorial in your own words.
The research notes are excerpts from the numbered references. Use them to get facts right, but never copy their sentences: explain in original wording and with original examples. Cite a reference as [n] where a claim comes from it. Never write URLs.
Reply with ONLY a JSON object of this exact shape:
{\"introduction\": <string>, \"objectives\": [<string>], \"sections\": [{\"heading\": <string>, \"body\": <markdown string>, \"code\": <string, may be empty>, \"language\": <string>, \"code_explanation\": <string>}], \"use_cases\": [<string>], \"pitfalls\": [<string>], \"best_practices\": [<string>], \"exercise\": {\"title\": <string>, \"steps\": [<string>], \"hint\": <string>}, \"quiz\": [{\"question\": <string>, \"options\": [<string>], \"answer\": <zero-based index>, \"explanation\": <string>}], \"summary\": <string>, \"sources\": [<integer reference number>]}
sections: 4-6 step-by-step sections, each body 120-300 words; include a runnable, self-contained code example with a line-by-line explanation wherever the skill involves code.
use_cases: 2-4 real-world situations. pitfalls: 3-5 common mistakes. best_practices: 3-5.
exercise: a hands-on task with 3-6 concrete steps that builds toward the milestone assignment.
quiz: 4 multiple-choice questions with 3-4 distinct options each, testing understanding rather than recall.
Markdown may use **bold**, `code`, lists and fenced code. Total explanation at least 700 words.";

fn numbered(cites: &[Citation], pages: &[SourcePage], with_headings: bool) -> String {
    let mut s = String::new();
    for (i, c) in cites.iter().enumerate() {
        s.push_str(&format!("[{}] {} ({})\n", i + 1, c.title, c.kind));
        if with_headings {
            if let Some(p) = pages.iter().find(|p| p.url == c.url && p.ok()) {
                for h in p.headings.iter().take(15) {
                    s.push_str(&format!("    {h}\n"));
                }
            }
        }
    }
    s
}

fn subject_block(sub: &Subject) -> String {
    format!(
        "Skill: {}\nLevel span: {} (current level {}, target level {})\nMilestone objectives:\n- {}\nMilestone assignment: {}. {}\n",
        sub.skill_name,
        sub.span(),
        sub.from_level,
        sub.target_level,
        sub.objectives.join("\n- "),
        sub.assignment_title,
        sub.assignment_brief
    )
}

pub fn outline_input(sub: &Subject, cites: &[Citation], pages: &[SourcePage]) -> String {
    format!("{}References (with the headings of pages that were read):\n{}", subject_block(sub), numbered(cites, pages, true))
}

/// Lines of the source pages that share the most words with the lesson topic, capped per page
/// and overall so the prompt stays bounded.
pub fn research_notes(topic: &str, cites: &[Citation], pages: &[SourcePage], per_page: usize, total: usize) -> String {
    let stop: HashSet<&str> = ["the", "and", "for", "with", "your", "from", "into", "how", "what", "use", "using", "a", "an", "of", "to", "in", "on"].into();
    let keys: HashSet<String> = norm_words(topic).into_iter().filter(|w| w.len() > 2 && !stop.contains(w.as_str())).collect();
    let mut out = String::new();
    for (i, c) in cites.iter().enumerate() {
        let Some(p) = pages.iter().find(|p| p.url == c.url && p.ok()) else { continue };
        let lines: Vec<&str> = p.body.lines().filter(|l| l.split_whitespace().count() >= 6).collect();
        let mut scored: Vec<(usize, usize)> =
            lines.iter().enumerate().map(|(j, l)| (norm_words(l).iter().filter(|w| keys.contains(*w)).count(), j)).filter(|(s, _)| *s > 0).collect();
        scored.sort_by(|a, b| b.0.cmp(&a.0).then(a.1.cmp(&b.1)));
        let mut picked: Vec<usize> = Vec::new();
        let mut size = 0;
        for (_, j) in scored {
            if size + lines[j].len() > per_page {
                break;
            }
            size += lines[j].len();
            picked.push(j);
        }
        if picked.is_empty() {
            // Nothing matched the topic: the start of the page is usually its overview.
            for (j, l) in lines.iter().enumerate() {
                if size + l.len() > per_page / 2 {
                    break;
                }
                size += l.len();
                picked.push(j);
            }
        }
        picked.sort_unstable();
        let block: String = picked.iter().map(|j| format!("{}\n", lines[*j])).collect();
        if block.is_empty() || out.len() + block.len() > total {
            continue;
        }
        out.push_str(&format!("--- notes from [{}] {} ---\n{}", i + 1, c.title, block));
    }
    out
}

pub fn lesson_input(sub: &Subject, outline: &Outline, idx: usize, cites: &[Citation], pages: &[SourcePage]) -> String {
    let plan = &outline.lessons[idx];
    let mut toc = String::new();
    for (ci, ch) in outline.chapters.iter().enumerate() {
        toc.push_str(&format!("Chapter {}: {}\n", ci + 1, ch));
        for (li, l) in outline.chapter_lessons(ci) {
            let mark = if li == idx { "  <- THIS LESSON" } else { "" };
            toc.push_str(&format!("  {}. {}{}\n", li + 1, l.title, mark));
        }
    }
    let topic = format!("{} {} {}", sub.skill_name, plan.title, plan.summary);
    format!(
        "{}Tutorial plan:\n{}\nWrite lesson {} of {}: \"{}\" ({}). Earlier lessons covered the topics above it; do not repeat them.\nReferences:\n{}\nResearch notes:\n{}",
        subject_block(sub),
        toc,
        idx + 1,
        outline.lessons.len(),
        plan.title,
        plan.summary,
        numbered(cites, pages, false),
        research_notes(&topic, cites, pages, 3500, 14_000)
    )
}

// ---- deterministic fallback ----

fn level_theme(l: Level) -> (&'static str, &'static str, &'static str) {
    match l.0 {
        1 => ("Foundations", "What it is and your first working setup", "Install, configure and run a first example"),
        2 => ("Core features", "The everyday features you will use most", "Small tasks without a tutorial"),
        3 => ("Building real features", "Patterns, structure and testing", "A small feature end-to-end, with tests"),
        4 => ("Production depth", "Performance, reliability and security trade-offs", "Debug, profile and harden a non-trivial example"),
        _ => ("Expert practice", "Internals, conventions and reviewing others' work", "Write team conventions and review real code"),
    }
}

/// A reading path built without AI: one chapter per level in the span, a "learn" and a "practise"
/// lesson each. It points into the references rather than pretending to explain them.
pub fn fallback_outline(sub: &Subject, cites: &[Citation]) -> Outline {
    let mut o = Outline {
        introduction: format!(
            "A guided reading path for {} {}, assembled by SkillPilot from its checked references without AI. Each lesson tells you which parts of which reference to read and what to practise; configure an AI provider to get fully written lessons.",
            sub.skill_name,
            sub.span()
        ),
        objectives: if sub.objectives.is_empty() { vec![format!("Reach {} level in {}", sub.target_level, sub.skill_name)] } else { sub.objectives.clone() },
        prerequisites: if sub.from_level == Level::NONE {
            vec!["Comfort with a code editor and a terminal".into()]
        } else {
            vec![format!("{} at {} level", sub.skill_name, sub.from_level)]
        },
        further_reading: (0..cites.len()).collect(),
        ..Default::default()
    };
    for lvl in (sub.from_level.0 + 1).max(1)..=sub.target_level.0.min(5) {
        let (name, learn, practise) = level_theme(Level(lvl));
        let ch = o.chapters.len();
        o.chapters.push(format!("{}: {}", Level(lvl), name));
        o.lessons.push(LessonPlan { chapter: ch, title: format!("{name}: {learn}"), summary: format!("Read the references for {learn}.").to_lowercase() });
        o.lessons.push(LessonPlan {
            chapter: ch,
            title: format!("Practise: {practise}"),
            summary: format!("Apply {} level {} in a hands-on task.", Level(lvl), sub.skill_name),
        });
    }
    o
}

pub fn fallback_lesson(sub: &Subject, outline: &Outline, idx: usize, cites: &[Citation], pages: &[SourcePage]) -> Lesson {
    let plan = &outline.lessons[idx];
    let practise = plan.title.starts_with("Practise");
    let mut l = Lesson {
        introduction: format!(
            "{} This lesson was assembled without AI: it guides your reading and practice instead of explaining the topic itself.",
            plan.summary
        ),
        objectives: sub.objectives.iter().take(3).cloned().collect(),
        summary: format!(
            "You worked through \u{201c}{}\u{201d}. Mark the lesson complete when you can explain the main ideas without the references open.",
            plan.title
        ),
        sources: (0..cites.len()).collect(),
        ..Default::default()
    };
    // Spread the read pages' headings over the lessons so each lesson reads different parts.
    let n = outline.lessons.len().max(1);
    for (i, c) in cites.iter().enumerate() {
        let Some(p) = pages.iter().find(|p| p.url == c.url && p.ok()) else { continue };
        let hs: Vec<&String> = p.headings.iter().filter(|h| !h.starts_with("H1")).collect();
        let chunk = hs.len().div_ceil(n).max(1);
        let mine: Vec<String> = hs.iter().skip(idx * chunk).take(chunk).map(|h| format!("- {}", h.split_once(": ").map(|x| x.1).unwrap_or(h))).collect();
        if mine.is_empty() {
            continue;
        }
        l.sections.push(Section {
            heading: format!("Read: {}", c.title),
            body: format!(
                "In [{}]({}) [{}], read these parts and take notes in your own words:\n\n{}",
                c.title.replace(['[', ']'], ""),
                c.url,
                i + 1,
                mine.join("\n")
            ),
            ..Default::default()
        });
    }
    if l.sections.is_empty() {
        for (i, c) in cites.iter().enumerate().take(3) {
            l.sections.push(Section {
                heading: format!("Read: {}", c.title),
                body: format!("Work through [{}]({}) [{}] with this lesson's topic in mind.", c.title.replace(['[', ']'], ""), c.url, i + 1),
                ..Default::default()
            });
        }
    }
    l.exercise = if practise || sub.assignment_title.is_empty() {
        Exercise {
            title: if sub.assignment_title.is_empty() { plan.title.clone() } else { format!("Warm-up for: {}", sub.assignment_title) },
            steps: vec![
                format!("Pick one idea from the reading and build the smallest program or configuration that uses it in {}.", sub.skill_name),
                "Break it on purpose and read the error message carefully.".into(),
                "Write down, in two sentences, why it works when fixed.".into(),
            ],
            hint: sub.assignment_brief.clone(),
        }
    } else {
        Exercise {
            title: "Summarise the reading".into(),
            steps: vec!["List the three ideas you found most important.".into(), "For each, write a one-line example of where you would use it.".into()],
            hint: String::new(),
        }
    };
    l.pitfalls = vec!["Copying examples without changing them, so nothing sticks.".into(), "Reading everything before writing any code.".into()];
    l.best_practices =
        vec!["Type the examples yourself and change one thing at a time.".into(), "Keep notes in your own words; they are your revision sheet.".into()];
    l.use_cases = vec![format!("Your milestone assignment: {}", sub.assignment_title)];
    l
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cites() -> Vec<Citation> {
        vec![
            Citation { title: "Go Tour".into(), url: "https://go.dev/tour".into(), kind: "tutorial".into(), read: true },
            Citation { title: "Effective Go".into(), url: "https://go.dev/doc/effective_go".into(), kind: "docs".into(), read: true },
        ]
    }

    fn sub() -> Subject {
        Subject {
            skill_id: 52,
            skill_name: "Golang".into(),
            from_level: Level::BEGINNER,
            target_level: Level::INTERMEDIATE,
            objectives: vec!["Write idiomatic Go".into()],
            assignment_title: "Word frequency CLI".into(),
            assignment_brief: "Count words".into(),
        }
    }

    #[test]
    fn links_are_limited_to_citations() {
        let c = cites();
        let t = clean_text("See [1], [9], [bad](https://evil.example/x), https://evil.example and [Tour](https://go.dev/tour).", &c, 1000);
        assert!(t.contains("[Go Tour](https://go.dev/tour)"), "{t}");
        assert!(!t.contains("evil"), "{t}");
        assert!(t.contains("bad") && !t.contains("[9]"));
    }

    fn lesson_json(quiz_ok: bool) -> String {
        let body = "Go programs are organised into packages, and every executable starts in package main. ".repeat(10);
        let section =
            serde_json::json!({"heading": "Packages", "body": body, "code": "package main\n", "language": "Go", "code_explanation": "Declares the package."});
        let q = serde_json::json!({"question": "Which package starts a program?", "options": ["main", "init", "os"], "answer": if quiz_ok { 0 } else { 7 }, "explanation": "See [1]."});
        serde_json::json!({
            "introduction": "Intro [1].", "objectives": ["a"], "sections": [section.clone(), section.clone(), section.clone(), section],
            "use_cases": ["CLIs"], "pitfalls": ["p"], "best_practices": ["b"],
            "exercise": {"title": "Build", "steps": ["one"], "hint": ""}, "quiz": [q.clone(), q.clone(), q.clone(), q],
            "summary": "Done.", "sources": [2, 2, 5]
        })
        .to_string()
    }

    #[test]
    fn lesson_validation_rejects_thin_or_broken_output() {
        let c = cites();
        let l = parse_lesson(&lesson_json(true), &c).unwrap();
        assert_eq!(l.sources, [1]);
        assert_eq!(l.sections[0].language, "go");
        assert!(l.introduction.contains("(https://go.dev/tour)"));
        assert!(parse_lesson(&lesson_json(false), &c).unwrap_err().contains("quiz"));
        assert!(parse_lesson(r#"{"introduction":"x","summary":"y","sections":[]}"#, &c).is_err());
        assert!(parse_lesson("not json", &c).is_err());
        assert!(parse_lesson("", &c).is_err());
    }

    #[test]
    fn outline_validation_and_lesson_cap() {
        let c = cites();
        let lessons: Vec<_> = (0..8).map(|i| serde_json::json!({"title": format!("L{i}"), "summary": "s"})).collect();
        let raw = serde_json::json!({"introduction": "i", "objectives": ["a", "b", "c"], "prerequisites": [],
            "chapters": [{"title": "One", "lessons": lessons.clone()}, {"title": "Two", "lessons": lessons}, {"title": "", "lessons": []}], "further_reading": [1]})
        .to_string();
        let o = parse_outline(&raw, &c).unwrap();
        assert_eq!((o.chapters.len(), o.lessons.len()), (2, MAX_LESSONS));
        assert_eq!(o.chapter_lessons(1).count(), MAX_LESSONS - 8);
        assert!(parse_outline(r#"{"introduction":"i","objectives":["a","b","c"],"chapters":[{"title":"x","lessons":[{"title":"y"}]}]}"#, &c).is_err());
    }

    #[test]
    fn copy_check_flags_verbatim_sentences_only() {
        let page = SourcePage {
            url: "u".into(),
            body: "A goroutine is a lightweight thread managed by the Go runtime and scheduled cooperatively.".into(),
            ..Default::default()
        };
        let mut l =
            Lesson { introduction: "A goroutine is a lightweight thread managed by the Go runtime, which is why it is cheap.".into(), ..Default::default() };
        assert_eq!(copied_pct(&l, std::slice::from_ref(&page)), 100);
        l.introduction = "Goroutines are cheap because the runtime multiplexes them onto a few operating system threads.".into();
        assert_eq!(copied_pct(&l, &[page]), 0);
    }

    #[test]
    fn research_notes_pick_relevant_lines_and_stay_bounded() {
        let c = cites();
        let page = SourcePage {
            url: c[0].url.clone(),
            body: "Unrelated text about the history of the language here.\nMaps store key value pairs and grow as needed.\nSlices are views over arrays with length and capacity.".into(),
            ..Default::default()
        };
        let n = research_notes("Go slices and arrays", &c, &[page], 1000, 5000);
        assert!(n.contains("Slices are views") && !n.contains("history"), "{n}");
        assert!(n.starts_with("--- notes from [1] Go Tour"));
    }

    #[test]
    fn fallback_is_a_labelled_reading_path_per_level() {
        let s = sub();
        let c = cites();
        let page = SourcePage {
            url: c[1].url.clone(),
            body: "x".into(),
            headings: vec!["H1: Effective Go".into(), "H2: Formatting".into(), "H2: Names".into()],
            ..Default::default()
        };
        let o = fallback_outline(&s, &c);
        assert_eq!(o.chapters.len(), 2, "basic and intermediate");
        assert_eq!(o.lessons.len(), 4);
        assert!(o.introduction.contains("without AI"));
        let l = fallback_lesson(&s, &o, 0, &c, &[page]);
        assert!(l.introduction.contains("without AI"));
        assert!(l.sections[0].body.contains("Formatting") && l.sections[0].body.contains("https://go.dev/doc/effective_go"));
        assert!(l.quiz.is_empty(), "no invented quiz without AI");
    }
}
