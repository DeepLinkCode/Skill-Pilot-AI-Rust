//! Research input for tutorials: the text of the curated reference pages.
//!
//! Only URLs that are already in `seeds/resources.json` are fetched, so the app never follows a
//! link a model invented. Pages are reduced to plain text (headings, paragraphs, code) with a
//! small HTML scanner, capped in size and cached in `source_pages`, because several tutorials
//! share the same references.

use std::sync::Arc;
use std::time::Duration;

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use sqlx::{PgPool, Row, types::Json};

use crate::apperr::AppResult;
use crate::library::Resource;

/// Longest page text kept per source (characters). Enough for a long docs page.
pub const MAX_PAGE_CHARS: usize = 24_000;

/// Pages fetched per tutorial. More sources make the prompt long without adding much.
pub const MAX_SOURCES: usize = 5;

/// How long a cached page stays fresh.
pub const PAGE_TTL: Duration = Duration::from_secs(14 * 24 * 3600);

/// The readable text of one reference page.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SourcePage {
    pub url: String,
    pub title: String,
    pub headings: Vec<String>,
    /// Extracted text, already capped at `MAX_PAGE_CHARS`.
    pub body: String,
    /// Empty when the page was read successfully.
    pub error: String,
    #[serde(default)]
    pub fetched_at: Option<DateTime<Utc>>,
}

impl SourcePage {
    pub fn ok(&self) -> bool {
        self.error.is_empty() && !self.body.is_empty()
    }

    pub fn words(&self) -> usize {
        self.body.split_whitespace().count()
    }
}

/// Fetches and caches the text of curated reference pages.
#[derive(Clone)]
pub struct SourceStore {
    pool: PgPool,
    client: reqwest::Client,
    timeout: Duration,
    /// Set in tests to a local server; production fetches the real URL.
    rewrite: Option<Rewrite>,
}

/// Maps a curated URL to the URL actually fetched.
pub type Rewrite = Arc<dyn Fn(&str) -> String + Send + Sync>;

impl SourceStore {
    pub fn new(pool: PgPool, client: reqwest::Client) -> Self {
        Self { pool, client, timeout: Duration::from_secs(12), rewrite: None }
    }

    /// Redirects fetches through `f` (tests point the curated URLs at a local server).
    pub fn with_rewrite(mut self, f: Rewrite) -> Self {
        self.rewrite = Some(f);
        self
    }

    /// Cached text for the first `MAX_SOURCES` readable resources, fetching what is missing or
    /// stale. Unreachable pages are remembered as failures so one bad link is not retried on
    /// every generation; the tutorial still cites them for further reading.
    pub async fn pages(&self, resources: &[Resource]) -> Vec<SourcePage> {
        let mut out = Vec::new();
        for r in resources {
            if out.len() >= MAX_SOURCES {
                break;
            }
            match self.page(&r.url).await {
                Ok(p) => out.push(p),
                Err(e) => {
                    tracing::warn!(error = %e, "tutorials: source cache failed");
                }
            }
        }
        out
    }

    async fn page(&self, url: &str) -> AppResult<SourcePage> {
        if let Some(p) = self.cached(url).await? {
            let age = p.fetched_at.map(|t| Utc::now().signed_duration_since(t)).unwrap_or_else(chrono::Duration::zero);
            if age.num_seconds().unsigned_abs() < PAGE_TTL.as_secs() {
                return Ok(p);
            }
        }
        let p = self.fetch(url).await;
        sqlx::query(
            "INSERT INTO source_pages (url, ok, title, headings, body, error, fetched_at)
             VALUES ($1, $2, $3, $4, $5, $6, now())
             ON CONFLICT (url) DO UPDATE SET ok = EXCLUDED.ok, title = EXCLUDED.title, headings = EXCLUDED.headings,
                 body = EXCLUDED.body, error = EXCLUDED.error, fetched_at = now()",
        )
        .bind(url)
        .bind(p.ok())
        .bind(&p.title)
        .bind(Json(&p.headings))
        .bind(&p.body)
        .bind(&p.error)
        .execute(&self.pool)
        .await?;
        Ok(p)
    }

    async fn cached(&self, url: &str) -> AppResult<Option<SourcePage>> {
        let r = sqlx::query("SELECT title, headings, body, error, fetched_at FROM source_pages WHERE url = $1").bind(url).fetch_optional(&self.pool).await?;
        Ok(r.map(|r| {
            let Json(headings): Json<Vec<String>> = r.get(1);
            SourcePage { url: url.to_string(), title: r.get(0), headings, body: r.get(2), error: r.get(3), fetched_at: Some(r.get(4)) }
        }))
    }

    /// One HTTPS GET with a timeout and a size cap. Never follows a non-curated URL: the caller
    /// only ever passes catalog URLs, and anything but https is refused here as well.
    async fn fetch(&self, url: &str) -> SourcePage {
        let mut page = SourcePage { url: url.to_string(), fetched_at: Some(Utc::now()), ..Default::default() };
        let target = match self.rewrite.as_ref() {
            Some(f) => f(url),
            None => url.to_string(),
        };
        let parsed = url::Url::parse(&target).ok().filter(|u| (u.scheme() == "https" || self.rewrite.is_some()) && u.host().is_some());
        let Some(parsed) = parsed else {
            page.error = "not an https URL".into();
            return page;
        };
        let res = self
            .client
            .get(parsed)
            .timeout(self.timeout)
            .header(reqwest::header::ACCEPT, "text/html,text/plain;q=0.9")
            .header(reqwest::header::USER_AGENT, "SkillPilotAI/0.1 (+learning-library research)")
            .send()
            .await;
        let res = match res {
            Ok(r) => r,
            Err(e) if e.is_timeout() => {
                page.error = "page did not respond in time".into();
                return page;
            }
            Err(_) => {
                page.error = "page could not be reached".into();
                return page;
            }
        };
        if !res.status().is_success() {
            page.error = format!("page returned HTTP {}", res.status().as_u16());
            return page;
        }
        let ctype = res.headers().get(reqwest::header::CONTENT_TYPE).and_then(|v| v.to_str().ok()).unwrap_or("").to_lowercase();
        if !(ctype.is_empty() || ctype.contains("html") || ctype.contains("text/plain")) {
            page.error = "page is not HTML".into();
            return page;
        }
        let body = match res.bytes().await {
            Ok(b) => b,
            Err(_) => {
                page.error = "page download failed".into();
                return page;
            }
        };
        // 4 MB of markup is plenty for any documentation page.
        let raw = String::from_utf8_lossy(&body[..body.len().min(4 << 20)]);
        let extracted = extract(&raw);
        if extracted.body.trim().is_empty() {
            page.error = "page had no readable text".into();
            return page;
        }
        page.title = extracted.title;
        page.headings = extracted.headings;
        page.body = extracted.body;
        page
    }
}

/// Plain text pulled out of an HTML document.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Extracted {
    pub title: String,
    pub headings: Vec<String>,
    pub body: String,
}

fn decode_entities(s: &str) -> String {
    if !s.contains('&') {
        return s.to_string();
    }
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(i) = rest.find('&') {
        out.push_str(&rest[..i]);
        let tail = &rest[i..];
        let end = tail[..tail.len().min(12)].find(';');
        match end.map(|e| (&tail[1..e], e)) {
            Some((name, e)) => {
                let ch = match name {
                    "amp" => Some('&'),
                    "lt" => Some('<'),
                    "gt" => Some('>'),
                    "quot" => Some('"'),
                    "apos" | "#39" => Some('\''),
                    "nbsp" => Some(' '),
                    "mdash" => Some('—'),
                    "ndash" => Some('–'),
                    "hellip" => Some('…'),
                    n if n.starts_with("#x") || n.starts_with("#X") => u32::from_str_radix(&n[2..], 16).ok().and_then(char::from_u32),
                    n if n.starts_with('#') => n[1..].parse::<u32>().ok().and_then(char::from_u32),
                    _ => None,
                };
                match ch {
                    Some(c) => out.push(c),
                    None => out.push_str(&tail[..=e]),
                }
                rest = &tail[e + 1..];
            }
            None => {
                out.push('&');
                rest = &tail[1..];
            }
        }
    }
    out.push_str(rest);
    out
}

fn tag_name(tag: &str) -> String {
    tag.trim_start_matches('/').chars().take_while(|c| c.is_ascii_alphanumeric()).collect::<String>().to_lowercase()
}

/// Reduces HTML to readable text: drops script, style, nav-like containers and all markup,
/// keeps block structure as newlines and records the headings. Deliberately simple — the text is
/// research input for the model, not something we render.
pub fn extract(html: &str) -> Extracted {
    const SKIP: [&str; 6] = ["script", "style", "noscript", "svg", "template", "iframe"];
    const BLOCK: [&str; 16] = ["p", "div", "section", "article", "li", "tr", "br", "pre", "h1", "h2", "h3", "h4", "h5", "h6", "blockquote", "td"];
    let mut out = Extracted::default();
    let mut text = String::new();
    let mut skip_until: Option<String> = None;
    let mut heading: Option<(String, usize)> = None;
    let mut in_title = false;
    let mut rest = html;
    while let Some(i) = rest.find('<') {
        let chunk = &rest[..i];
        if skip_until.is_none() && !chunk.is_empty() {
            let decoded = decode_entities(chunk);
            if in_title {
                out.title.push_str(decoded.trim());
            }
            text.push_str(&decoded);
        }
        rest = &rest[i + 1..];
        let Some(close) = rest.find('>') else { break };
        let tag = &rest[..close];
        rest = &rest[close + 1..];
        let name = tag_name(tag);
        let closing = tag.starts_with('/');
        if let Some(open) = &skip_until {
            if closing && &name == open {
                skip_until = None;
            }
            continue;
        }
        if !closing && SKIP.contains(&name.as_str()) {
            // Self-closing tags never open a skipped region.
            if !tag.ends_with('/') {
                skip_until = Some(name);
            }
            continue;
        }
        match name.as_str() {
            "title" => in_title = !closing,
            "h1" | "h2" | "h3" | "h4" => {
                if closing {
                    if let Some((level, start)) = heading.take() {
                        let h = text[start.min(text.len())..].trim().to_string();
                        if !h.is_empty() && h.chars().count() <= 120 && out.headings.len() < 40 {
                            out.headings.push(format!("{level}: {h}"));
                        }
                    }
                } else {
                    text.push('\n');
                    heading = Some((name.to_uppercase(), text.len()));
                }
            }
            _ => {}
        }
        if BLOCK.contains(&name.as_str()) && !text.ends_with('\n') {
            text.push('\n');
        }
    }
    if skip_until.is_none() {
        text.push_str(&decode_entities(rest));
    }
    out.title = squeeze(&out.title);
    out.body = tidy(&text);
    out
}

fn squeeze(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Collapses runs of whitespace per line, drops empty and boilerplate-short lines and caps the
/// result at `MAX_PAGE_CHARS`.
fn tidy(s: &str) -> String {
    let mut lines: Vec<String> = Vec::new();
    for line in s.lines() {
        let l = squeeze(line);
        if l.is_empty() {
            continue;
        }
        if lines.last().map(|p| *p == l).unwrap_or(false) {
            continue;
        }
        lines.push(l);
    }
    let mut out = String::new();
    for l in lines {
        if out.chars().count() + l.chars().count() + 1 > MAX_PAGE_CHARS {
            break;
        }
        out.push_str(&l);
        out.push('\n');
    }
    out.trim_end().to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extracts_text_headings_and_title_and_drops_scripts() {
        let html = r#"<html><head><title> Go &amp; Testing </title>
            <style>body{color:red}</style></head>
            <body><nav>Home</nav><h1>Table-driven tests</h1>
            <p>Use a slice of structs &lt;T&gt; for cases.</p>
            <script>alert("x")</script>
            <h2>Subtests</h2><pre><code>t.Run(name, func(t *testing.T) {})</code></pre>
            <ul><li>one</li><li>two</li></ul></body></html>"#;
        let e = extract(html);
        assert_eq!(e.title, "Go & Testing");
        assert_eq!(e.headings, ["H1: Table-driven tests", "H2: Subtests"]);
        assert!(e.body.contains("Use a slice of structs <T> for cases."));
        assert!(e.body.contains("t.Run(name, func(t *testing.T) {})"));
        assert!(e.body.contains("one\ntwo"), "{}", e.body);
        assert!(!e.body.contains("alert") && !e.body.contains("color:red"));
    }

    #[test]
    fn body_is_capped_and_entities_decoded() {
        let big = format!("<p>{}</p>", "word ".repeat(20_000));
        let e = extract(&big);
        assert!(e.body.chars().count() <= MAX_PAGE_CHARS);
        assert_eq!(extract("<p>a &#65; &hellip; &unknown; &#x42;</p>").body, "a A … &unknown; B");
        assert!(extract("<p></p>").body.is_empty());
    }

    #[test]
    fn page_status_helpers() {
        let p = SourcePage { url: "u".into(), body: "a b c".into(), ..Default::default() };
        assert!(p.ok() && p.words() == 3);
        let bad = SourcePage { url: "u".into(), error: "nope".into(), ..Default::default() };
        assert!(!bad.ok());
    }
}
