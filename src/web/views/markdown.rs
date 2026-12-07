//! Renders the small Markdown subset LLM replies use (headings, bold, italics, inline code, fenced
//! code, lists, paragraphs, https links). All text is HTML-escaped first and only the tags produced
//! here are emitted, so model output can never inject markup.

use std::sync::LazyLock;

use regex::Regex;

fn esc(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&#39;")
}

fn unesc(s: &str) -> String {
    s.replace("&#39;", "'")
        .replace("&quot;", "\"")
        .replace("&gt;", ">")
        .replace("&lt;", "<")
        .replace("&amp;", "&")
}

pub fn render(src: &str) -> String {
    let src = src.replace("\r\n", "\n");
    let lines: Vec<&str> = src.split('\n').collect();
    let mut b = String::new();
    let mut list = "";
    let mut para: Vec<String> = Vec::new();
    let flush = |b: &mut String, para: &mut Vec<String>| {
        if !para.is_empty() {
            b.push_str(&format!("<p>{}</p>", inline(&para.join(" "))));
            para.clear();
        }
    };
    let close = |b: &mut String, list: &mut &str| {
        if !list.is_empty() {
            b.push_str(&format!("</{list}>"));
            *list = "";
        }
    };
    let mut i = 0;
    while i < lines.len() {
        let line = lines[i].trim_end();
        let t = line.trim();
        if t.starts_with("```") {
            flush(&mut b, &mut para);
            close(&mut b, &mut list);
            let mut code = Vec::new();
            i += 1;
            while i < lines.len() && !lines[i].trim().starts_with("```") {
                code.push(lines[i]);
                i += 1;
            }
            b.push_str(&format!(
                "<pre><code>{}</code></pre>",
                esc(&code.join("\n"))
            ));
        } else if t.is_empty() {
            flush(&mut b, &mut para);
            close(&mut b, &mut list);
        } else if t.starts_with('#') {
            flush(&mut b, &mut para);
            close(&mut b, &mut list);
            let level = t.len() - t.trim_start_matches('#').len();
            let tag = if level >= 3 { "h5" } else { "h4" };
            b.push_str(&format!("<{tag}>{}</{tag}>", inline(t[level..].trim())));
        } else if t == "---" || t == "***" {
            flush(&mut b, &mut para);
            close(&mut b, &mut list);
            b.push_str("<hr>");
        } else if let Some(item) = bullet(t) {
            flush(&mut b, &mut para);
            if list != "ul" {
                close(&mut b, &mut list);
                b.push_str("<ul>");
                list = "ul";
            }
            b.push_str(&format!("<li>{}</li>", inline(item)));
        } else if let Some(item) = ordered(t) {
            flush(&mut b, &mut para);
            if list != "ol" {
                close(&mut b, &mut list);
                b.push_str("<ol>");
                list = "ol";
            }
            b.push_str(&format!("<li>{}</li>", inline(item)));
        } else if !list.is_empty()
            && (line.starts_with("  ") || line.starts_with('\t'))
            && b.ends_with("</li>")
        {
            // Continuation of the previous list item.
            b.truncate(b.len() - 5);
            b.push_str(&format!(" {}</li>", inline(t)));
        } else {
            close(&mut b, &mut list);
            para.push(t.to_string());
        }
        i += 1;
    }
    flush(&mut b, &mut para);
    close(&mut b, &mut list);
    b
}

fn bullet(s: &str) -> Option<&str> {
    ["* ", "- ", "• "]
        .iter()
        .find_map(|p| s.strip_prefix(p))
        .map(str::trim)
}

fn ordered(s: &str) -> Option<&str> {
    let digits = s.bytes().take(3).take_while(u8::is_ascii_digit).count();
    let rest = &s[digits..];
    (digits > 0 && (rest.starts_with(". ") || rest.starts_with(") "))).then(|| rest[2..].trim())
}

/// Escapes text, then applies `code`, **bold**, *italic* and https links.
fn inline(s: &str) -> String {
    let parts: Vec<&str> = s.split('`').collect();
    let n = parts.len();
    let mut b = String::new();
    for (i, p) in parts.iter().enumerate() {
        if i % 2 == 1 && i < n - 1 {
            b.push_str(&format!("<code>{}</code>", esc(p)));
        } else {
            let p = if i % 2 == 1 {
                format!("`{p}")
            } else {
                p.to_string()
            };
            b.push_str(&links(&emphasis(&esc(&p))));
        }
    }
    b
}

fn emphasis(s: &str) -> String {
    let s = wrap_pairs(s, "**", "<strong>", "</strong>");
    let s = wrap_pairs(&s, "__", "<strong>", "</strong>");
    wrap_pairs(&s, "*", "<em>", "</em>")
}

/// Balanced delimiter pairs only: the opener must be followed by a non-space and the span closed.
fn wrap_pairs(s: &str, delim: &str, open: &str, close: &str) -> String {
    let mut b = String::new();
    let mut s = s;
    loop {
        let Some(i) = s.find(delim) else {
            b.push_str(s);
            return b;
        };
        let rest = &s[i + delim.len()..];
        match rest.find(delim) {
            Some(j) if j > 0 && !rest.starts_with(' ') && !rest[..j].ends_with(' ') => {
                b.push_str(&s[..i]);
                b.push_str(open);
                b.push_str(&rest[..j]);
                b.push_str(close);
                s = &rest[j + delim.len()..];
            }
            _ => {
                b.push_str(&s[..i + delim.len()]);
                s = rest;
            }
        }
    }
}

static LINK: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"\[([^\[\]]{1,200})\]\((https://[^\s()<>"]+)\)"#).expect("regex")
});

/// Only https links become anchors (new tab, no referrer); anything else stays literal.
fn links(s: &str) -> String {
    LINK.replace_all(s, |c: &regex::Captures| {
        match url::Url::parse(&unesc(&c[2])) {
            Ok(u) if u.scheme() == "https" && u.host().is_some() && u.username().is_empty() => {
                format!(
                    r#"<a href="{}" target="_blank" rel="noopener noreferrer">{}</a>"#,
                    esc(u.as_str()),
                    &c[1]
                )
            }
            _ => c[0].to_string(),
        }
    })
    .into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn escapes_and_formats() {
        let h = render(
            "# Title\n**bold** and *it* `<b>`\n\n- one\n- two\n\n1. a\n2. b\n```\n<script>\n```",
        );
        assert_eq!(
            h,
            "<h4>Title</h4><p><strong>bold</strong> and <em>it</em> <code>&lt;b&gt;</code></p><ul><li>one</li><li>two</li></ul><ol><li>a</li><li>b</li></ol><pre><code>&lt;script&gt;</code></pre>"
        );
    }

    #[test]
    fn only_https_links() {
        assert!(
            render("[Go](https://go.dev/doc)")
                .contains(r#"<a href="https://go.dev/doc" target="_blank""#)
        );
        assert!(!render("[x](javascript:alert(1))").contains("<a"));
        assert!(!render("[x](http://plain.example)").contains("<a"));
        assert!(!render("<img src=x onerror=alert(1)>").contains("<img"));
        assert_eq!(render("2 * 3 * 4"), "<p>2 * 3 * 4</p>");
    }
}
