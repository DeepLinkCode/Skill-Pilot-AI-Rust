//! Page chrome, shared components and formatting helpers.

use std::sync::OnceLock;

use chrono::{DateTime, Utc};
use maud::{DOCTYPE, Markup, PreEscaped, html};

use crate::gaps;
use crate::profile::Profile;
use crate::roadmap::Status;

/// Appended to static asset URLs so browsers fetch new CSS/JS after a deploy (hash of the files).
pub static ASSET_VERSION: OnceLock<String> = OnceLock::new();

pub fn asset(path: &str) -> String {
    format!(
        "{path}?v={}",
        ASSET_VERSION.get().map(String::as_str).unwrap_or("dev")
    )
}

/// Data every authenticated page needs.
#[derive(Clone, Default)]
pub struct Chrome {
    pub title: String,
    pub active: &'static str,
    pub user: Profile,
    pub ai: AiStatus,
    pub flash: String,
    pub email: String,
    /// Profile picture URL, or "" for initials.
    pub avatar: String,
}

#[derive(Clone, Default)]
pub struct AiStatus {
    pub configured: bool,
    pub name: String,
    pub simulated: bool,
    pub failure_mode: String,
    pub failure_label: String,
}

pub fn theme_attr(t: &str) -> &str {
    if crate::profile::valid_theme(t) {
        t
    } else {
        "system"
    }
}

fn color_scheme(t: &str) -> &'static str {
    match theme_attr(t) {
        "light" => "light",
        "dark" => "dark",
        _ => "light dark",
    }
}

const NAV: [(&str, &str, &str, &str); 8] = [
    ("overview", "Overview", "/", "\u{25ce}"),
    ("skills", "My Skills", "/skills", "\u{25c6}"),
    ("intel", "Skill Intelligence", "/intel", "\u{2b21}"),
    ("roadmap", "Learning Roadmap", "/roadmap", "\u{279c}"),
    ("mentor", "AI Mentor", "/mentor", "\u{2726}"),
    ("library", "Learning Library", "/library", "\u{2756}"),
    ("progress", "Progress", "/progress", "\u{25a4}"),
    ("settings", "Settings", "/settings", "\u{2699}"),
];

const HTMX_CONFIG: &str = r#"{"includeIndicatorStyles":false,"allowEval":false,"allowScriptTags":false,"selfRequestsOnly":true,"responseHandling":[{"code":"204","swap":false},{"code":"...","swap":true}]}"#;

pub fn head(title: &str, theme: &str) -> Markup {
    html! {
        meta charset="utf-8";
        meta name="viewport" content="width=device-width, initial-scale=1";
        meta name="color-scheme" content=(color_scheme(theme));
        title { (title) " · SkillPilot AI" }
        link rel="stylesheet" href=(asset("/static/css/app.css"));
        link rel="icon" href="/static/img/logo.svg" type="image/svg+xml";
    }
}

pub fn layout(c: &Chrome, body: Markup) -> Markup {
    html! {
        (DOCTYPE)
        html lang="en" data-theme=(theme_attr(&c.user.theme)) {
            head {
                (head(&c.title, &c.user.theme))
                meta name="htmx-config" content=(HTMX_CONFIG);
                script src=(asset("/static/js/htmx.min.js")) defer {}
                script src=(asset("/static/js/app.js")) defer {}
            }
            body hx-boost="true" {
                a.skip-link href="#main" { "Skip to content" }
                div.shell {
                    aside.sidebar {
                        div.sidebar-top {
                            (brand())
                            input #nav-toggle.nav-toggle type="checkbox" aria-label="Show navigation";
                            label.nav-toggle-btn for="nav-toggle" aria-hidden="true" { span {} span {} span {} }
                        }
                        div.sidebar-body {
                            nav.nav aria-label="Main" {
                                @for (key, label, href, icon) in NAV {
                                    a.nav-link.active[key == c.active] href=(href) aria-current=(if key == c.active { "page" } else { "false" }) {
                                        span.nav-icon aria-hidden="true" { (icon) } (label)
                                    }
                                }
                            }
                            div.sidebar-foot {
                                (ai_badge(&c.ai))
                                (theme_switch(&c.user.theme))
                                div.who {
                                    (avatar(&c.user.display_name, &c.avatar))
                                    span.who-text {
                                        strong { (c.user.display_name) }
                                        small { @if !c.email.is_empty() { (c.email) } @else { (c.user.job_title) } }
                                    }
                                    form.who-out method="post" action="/logout" hx-boost="false" {
                                        button.icon-btn type="submit" title="Sign out" aria-label="Sign out" { "\u{23fb}" }
                                    }
                                }
                                @if c.user.is_demo { p.demo-flag { "Demo account · synthetic data" } }
                            }
                        }
                    }
                    main #main.main tabindex="-1" { (body) }
                }
                div #toasts.toasts aria-live="polite" role="status" {
                    @if !c.flash.is_empty() { div.toast { (c.flash) } }
                }
            }
        }
    }
}

pub fn brand() -> Markup {
    html! {
        a.brand href="/" {
            img.brand-mark src="/static/img/logo.svg" alt="" width="34" height="34";
            span { strong { "SkillPilot" } " " em { "AI" } small { "Your skills. Your next level." } }
        }
    }
}

/// Posts the preference; works without JS and app.js applies it instantly.
pub fn theme_switch(current: &str) -> Markup {
    let cur = theme_attr(current);
    html! {
        form.theme-switch method="post" action="/theme" hx-boost="false" aria-label="Colour theme" {
            @for (value, label, icon) in [("light", "Light", "\u{2600}"), ("dark", "Dark", "\u{263e}"), ("system", "System", "\u{25d0}")] {
                button.theme-opt.on[value == cur] type="submit" name="theme" value=(value) aria-pressed=(value == cur) title=(format!("{label} theme")) {
                    span aria-hidden="true" { (icon) } span.theme-label { (label) }
                }
            }
        }
    }
}

pub fn ai_badge(ai: &AiStatus) -> Markup {
    html! {
        @if ai.simulated {
            a.ai-badge.warn href="/settings" title=(format!("Failure lab: {}", ai.failure_label)) { span.dot {} "AI outage simulated" }
        } @else if ai.configured {
            a.ai-badge.ok href="/settings" title=(ai.name) { span.dot {} "AI: " (ai.name) }
        } @else {
            a.ai-badge.off href="/settings" title="No LLM configured; deterministic fallback in use" { span.dot {} "Fallback mode (no AI)" }
        }
    }
}

pub fn page_head(title: &str, subtitle: &str, actions: Markup) -> Markup {
    html! {
        header.page-head {
            div { h1 { (title) } @if !subtitle.is_empty() { p.muted { (subtitle) } } }
            div.page-actions { (actions) }
        }
    }
}

/// Width class w0…w20 (5% steps), because the CSP forbids inline styles.
pub fn meter(value: i32, label: &str) -> Markup {
    let cls = format!("w{}", value.clamp(0, 100) / 5);
    html! {
        div.meter role="progressbar" aria-valuenow=(value) aria-valuemin="0" aria-valuemax="100" aria-label=(label) { span class=(cls) {} }
    }
}

pub fn level_pips(current: i16, target: i16) -> Markup {
    html! {
        span.pips aria-label=(format!("level {current} of target {target}")) {
            @for i in 1..=5i16 { i.on[i <= current].target[i > current && i <= target] {} }
        }
    }
}

pub fn empty(title: &str, body: &str, extra: Markup) -> Markup {
    html! { div.empty { h3 { (title) } p.muted { (body) } (extra) } }
}

pub fn error_box(msg: &str) -> Markup {
    html! { div.alert.error role="alert" { (msg) } }
}

/// The profile picture over the initials; app.js reveals the initials if the image fails.
pub fn avatar(name: &str, src: &str) -> Markup {
    html! {
        span.avatar aria-hidden="true" {
            (initials(name))
            @if !src.is_empty() {
                img.avatar-img src=(src) alt="" width="32" height="32" loading="lazy" referrerpolicy="no-referrer" data-avatar;
            }
        }
    }
}

pub fn mode_tag(mode: &str) -> Markup {
    html! { @if mode == "llm" { span.tag.ai { "AI" } } @else { span.tag.fallback { "Fallback" } } }
}

pub fn md(s: &str) -> Markup {
    PreEscaped(super::markdown::render(s))
}

pub fn initials(name: &str) -> String {
    let out: String = name
        .split_whitespace()
        .filter_map(|w| w.chars().next())
        .filter(|c| c.is_ascii_alphabetic())
        .take(2)
        .collect();
    if out.is_empty() {
        "?".into()
    } else {
        out.to_uppercase()
    }
}

pub fn years(y: f64) -> String {
    if y.fract() == 0.0 {
        format!("{}", y as i64)
    } else {
        format!("{y:.1}")
    }
}

pub fn when(t: Option<DateTime<Utc>>) -> String {
    let Some(t) = t else { return String::new() };
    let d = Utc::now() - t;
    if d.num_seconds() < 60 {
        "just now".into()
    } else if d.num_minutes() < 60 {
        format!("{} min ago", d.num_minutes())
    } else if d.num_hours() < 24 {
        format!("{} h ago", d.num_hours())
    } else {
        t.format("%-d %b %Y").to_string()
    }
}

pub fn kind_label(k: &str) -> &str {
    match k {
        "role" => "Target role",
        "stack" => "Technology stack",
        "project" => "Project",
        "transition" => "Career transition",
        other => other,
    }
}

pub fn origin_label(o: &str) -> &'static str {
    match o {
        "agent" => "by AI Mentor",
        "assignment" => "via assignment",
        _ => "manually",
    }
}

pub fn action_label(from: Status, to: Status) -> &'static str {
    match to {
        Status::InProgress if from == Status::Completed => "Reopen",
        Status::InProgress if matches!(from, Status::Blocked | Status::Skipped) => "Resume",
        Status::InProgress => "Start",
        Status::Completed => "Mark complete",
        Status::Blocked => "Blocked",
        Status::Skipped => "Skip",
        Status::NotStarted => "Reset",
    }
}

pub fn summary_count(s: &crate::roadmap::Summary) -> String {
    format!(
        "{} kept · {} added · {} dropped · {} preserved",
        s.kept.len(),
        s.added.len(),
        s.dropped.len(),
        s.preserved.len()
    )
}

pub fn truncate(s: &str, n: usize) -> String {
    if s.chars().count() > n {
        s.chars().take(n).collect::<String>() + "…"
    } else {
        s.into()
    }
}

/// Largest explicit gaps first, keeping learning order for ties.
pub fn top_gaps(r: &gaps::GapResult, n: usize) -> Vec<&gaps::Item> {
    let mut v: Vec<&gaps::Item> = r.gaps().into_iter().filter(|i| !i.implied).collect();
    v.sort_by_key(|i| std::cmp::Reverse(i.delta()));
    v.truncate(n);
    v
}

pub fn host_of(raw: &str) -> String {
    url::Url::parse(raw)
        .ok()
        .and_then(|u| {
            u.host_str()
                .map(|h| h.trim_start_matches("www.").to_string())
        })
        .unwrap_or_default()
}

pub fn pretty_json(raw: &str) -> String {
    let s = serde_json::from_str::<serde_json::Value>(raw)
        .ok()
        .and_then(|v| serde_json::to_string_pretty(&v).ok())
        .unwrap_or_else(|| raw.into());
    if s.len() > 2500 {
        let mut end = 2500;
        while !s.is_char_boundary(end) {
            end -= 1;
        }
        format!("{}\n…", &s[..end])
    } else {
        s
    }
}

/// A notice on the sign-in page; level is "info" or "error".
#[derive(Clone, Default)]
pub struct Notice {
    pub level: &'static str,
    pub text: &'static str,
}

pub struct LoginData {
    pub theme: String,
    pub local: bool,
    pub next: String,
    pub notice: Notice,
}

pub fn login(d: &LoginData) -> Markup {
    html! {
        (DOCTYPE)
        html lang="en" data-theme=(theme_attr(&d.theme)) {
            head { (head("Sign in", &d.theme)) script src=(asset("/static/js/app.js")) defer {} }
            body.auth-page {
                main.auth-shell {
                    section.auth-hero aria-hidden="true" {
                        div.hero-inner {
                            p.eyebrow { "Adaptive developer learning" }
                            h2 { "From where you are to the role you want, one verified step at a time." }
                            ul.hero-points {
                                li { strong { "Skill DNA" } span { "Your real proficiency on a curated skill graph." } }
                                li { strong { "Deterministic gap analysis" } span { "Coverage and prerequisites computed in Rust, never guessed." } }
                                li { strong { "Dependency-ordered roadmap" } span { "Versioned, replanned as your goals change." } }
                                li { strong { "Tool-calling AI mentor" } span { "Reads and updates your data through validated functions, with a labelled fallback." } }
                            }
                        }
                    }
                    section.auth-card {
                        div.auth-brand {
                            img.brand-mark.big src="/static/img/logo.svg" alt="" width="56" height="56";
                            h1 { "SkillPilot " em { "AI" } }
                            p.tagline { "Your skills. Your next level." }
                        }
                        @if !d.notice.text.is_empty() {
                            div class=(format!("alert {}", d.notice.level)) role=(if d.notice.level == "error" { "alert" } else { "status" }) { (d.notice.text) }
                        }
                        @if d.local {
                            p.muted.small { "Local development mode: no identity provider is configured." }
                            form method="post" action="/demo" data-loading="Opening demo…" { button.btn.primary.big.block type="submit" { "Open the demo profile" } }
                            form.inline-form method="post" action="/start" data-loading="Creating…" {
                                input name="display_name" placeholder="Your display name" required maxlength="80" aria-label="Display name";
                                button.btn type="submit" { "Create local profile" }
                            }
                        } @else {
                            p.muted { "Sign in to continue to your personal skill profile, roadmap and mentor." }
                            form method="post" action="/login" data-loading="Redirecting to secure sign-in…" {
                                input type="hidden" name="next" value=(d.next);
                                button.btn.primary.big.block type="submit" { "Sign in" }
                            }
                            form method="post" action="/login" data-loading="Redirecting…" {
                                input type="hidden" name="next" value=(d.next);
                                input type="hidden" name="screen_hint" value="signup";
                                button.btn.ghost.block type="submit" { "Create an account" }
                            }
                            p.small.muted.center { "Secured by Auth0 Universal Login. SkillPilot never sees your password." }
                        }
                        div.auth-foot { (theme_switch(&d.theme)) }
                    }
                }
            }
        }
    }
}

pub fn error_page(theme: &str, code: u16, title: &str, msg: &str) -> Markup {
    html! {
        (DOCTYPE)
        html lang="en" data-theme=(theme_attr(theme)) {
            head { (head(title, theme)) }
            body.auth-page {
                main.auth-shell.single {
                    section.auth-card {
                        div.auth-brand {
                            img.brand-mark.big src="/static/img/logo.svg" alt="" width="56" height="56";
                            p.error-code { (code) }
                            h1 { (title) }
                        }
                        p.muted.center { (msg) }
                        a.btn.primary.block href="/" { "Back to SkillPilot" }
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn helpers() {
        assert_eq!(initials("Alex Rivera (demo)"), "AR");
        assert_eq!(initials("  "), "?");
        assert_eq!(years(7.0), "7");
        assert_eq!(years(0.5), "0.5");
        assert_eq!(host_of("https://www.go.dev/doc"), "go.dev");
        assert_eq!(meter(57, "x").into_string().matches("w11").count(), 1);
    }

    #[test]
    fn layout_has_no_inline_script_or_style() {
        let c = Chrome {
            title: "T".into(),
            active: "overview",
            ..Default::default()
        };
        let h = layout(&c, html! { p { "<script>alert(1)</script>" } }).into_string();
        assert!(!h.contains("<script>alert"));
        assert!(!h.contains("style="));
        assert!(h.contains(r#"aria-current="page""#));
        assert!(h.contains("Fallback mode (no AI)"));
    }
}
