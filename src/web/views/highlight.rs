//! Server-side syntax highlighting for code blocks (tutorial lessons, fenced Markdown, submitted
//! solutions). `syntect` tokenises with Sublime grammars (plus `two-face` for TypeScript and other
//! languages missing from syntect's defaults) and emits `<span class="hl-…">` with escaped text, so
//! it is CSP-safe, needs no JavaScript, and themes through CSS variables for light and dark mode.

use std::sync::LazyLock;

use syntect::html::{ClassStyle, ClassedHTMLGenerator};
use syntect::parsing::SyntaxSet;
use syntect::util::LinesWithEndings;

static SYNTAXES: LazyLock<SyntaxSet> = LazyLock::new(two_face::syntax::extra_newlines);

/// Larger blocks are shown escaped but unhighlighted, bounding the work per request.
const MAX_BYTES: usize = 40_000;

/// Loads the grammars off the request path (the first parse otherwise pays for it).
pub fn warm() {
    std::thread::spawn(|| LazyLock::force(&SYNTAXES));
}

fn esc(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;").replace('\'', "&#39;")
}

/// Maps a fence tag or a lesson's language label to a grammar extension.
pub fn canonical(lang: &str) -> Option<&'static str> {
    let l = lang.trim().to_ascii_lowercase();
    Some(match l.split_whitespace().next().unwrap_or("") {
        "go" | "golang" => "go",
        "rust" | "rs" => "rs",
        "js" | "javascript" | "node" | "nodejs" | "jsx" | "mjs" | "cjs" => "js",
        "ts" | "typescript" | "tsx" => "ts",
        "sql" | "postgres" | "postgresql" | "psql" | "plpgsql" | "pgsql" => "sql",
        "bash" | "sh" | "shell" | "zsh" | "console" | "terminal" => "sh",
        "json" | "jsonc" => "json",
        "py" | "python" => "py",
        "yaml" | "yml" => "yaml",
        "toml" => "toml",
        "html" => "html",
        "css" => "css",
        "dockerfile" | "docker" => "Dockerfile",
        "php" => "php",
        _ => return None,
    })
}

/// The language to assume for an unfenced submission, from the milestone's skill name.
pub fn lang_for_skill(skill: &str) -> &'static str {
    let s = skill.to_ascii_lowercase();
    let has = |w: &str| s.split(|c: char| !c.is_ascii_alphanumeric()).any(|t| t == w);
    if has("go") || has("golang") {
        "go"
    } else if has("rust") {
        "rust"
    } else if s.contains("typescript") {
        "ts"
    } else if s.contains("javascript") || has("node") || has("react") {
        "js"
    } else if s.contains("sql") || s.contains("postgres") {
        "sql"
    } else if has("bash") || has("shell") || has("linux") {
        "bash"
    } else {
        ""
    }
}

/// Highlighted, escaped HTML for the inside of a `<code>` element. Unknown languages, oversized
/// input and tokeniser errors fall back to plain escaped text with the same `textContent`.
pub fn code(src: &str, lang: &str) -> String {
    let Some(ext) = canonical(lang) else { return esc(src) };
    if src.len() > MAX_BYTES {
        return esc(src);
    }
    let ss = &*SYNTAXES;
    let Some(syntax) = ss.find_syntax_by_extension(ext).or_else(|| ss.find_syntax_by_name(ext)) else { return esc(src) };
    let mut g = ClassedHTMLGenerator::new_with_class_style(syntax, ss, ClassStyle::SpacedPrefixed { prefix: "hl-" });
    for line in LinesWithEndings::from(src) {
        if g.parse_html_for_line_which_includes_newline(line).is_err() {
            return esc(src);
        }
    }
    g.finalize()
}

/// A submitted solution: fenced blocks use their tag (or `hint`), prose between fences stays plain,
/// and a submission without fences is treated as code in `hint`. The text is kept verbatim.
pub fn submission(src: &str, hint: &str) -> String {
    if !src.lines().any(|l| l.trim_start().starts_with("```")) {
        return code(src, hint);
    }
    let mut out = String::new();
    let mut buf = String::new();
    let mut fence: Option<String> = None;
    for line in LinesWithEndings::from(src) {
        let t = line.trim_start();
        if let Some(tag) = t.strip_prefix("```") {
            match fence.take() {
                Some(lang) => out.push_str(&code(&buf, &lang)),
                None => {
                    out.push_str(&esc(&buf));
                    let tag = tag.trim();
                    fence = Some(if tag.is_empty() { hint.to_string() } else { tag.to_string() });
                }
            }
            buf.clear();
            out.push_str(&esc(line));
        } else {
            buf.push_str(line);
        }
    }
    match fence {
        Some(lang) => out.push_str(&code(&buf, &lang)),
        None => out.push_str(&esc(&buf)),
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text(html: &str) -> String {
        let tags = regex::Regex::new("<[^>]+>").expect("regex");
        let t = tags.replace_all(html, "");
        t.replace("&quot;", "\"").replace("&#39;", "'").replace("&lt;", "<").replace("&gt;", ">").replace("&amp;", "&")
    }

    #[test]
    fn highlights_every_required_language() {
        let cases = [
            ("go", "func main() { fmt.Println(\"hi\") } // c"),
            ("rust", "fn main() { let x: u32 = 1; } // c"),
            ("javascript", "const x = () => \"s\"; // c"),
            ("typescript", "let n: number = 1; // c"),
            ("sql", "SELECT id FROM users WHERE x = 'a'; -- c"),
            ("bash", "if [ -f x ]; then echo \"hi\"; fi # c"),
            ("json", "{\"a\": 1, \"b\": true}"),
        ];
        for (lang, src) in cases {
            let h = code(src, lang);
            assert!(h.contains("hl-string") || h.contains("hl-constant"), "{lang}: no tokens in {h}");
            assert!(h.contains("hl-keyword") || h.contains("hl-storage") || h.contains("hl-json"), "{lang}: no keywords in {h}");
            assert_eq!(text(&h), src, "{lang}: text changed");
        }
    }

    #[test]
    fn escapes_and_falls_back() {
        let h = code("x := \"<script>alert(1)</script>\"", "go");
        assert!(!h.contains("<script>") && h.contains("&lt;script&gt;"));
        assert_eq!(code("<b>", "brainfuck"), "&lt;b&gt;");
        let big = "a".repeat(MAX_BYTES + 1);
        assert_eq!(code(&big, "go"), big);
    }

    #[test]
    fn submissions_keep_text_and_highlight_fences() {
        let src = "My answer:\n```go\nfunc f() {}\n```\nThat is all <ok>.";
        let h = submission(src, "");
        assert!(h.contains("hl-go") && h.contains("&lt;ok&gt;"));
        assert_eq!(text(&h), src);
        assert!(submission("SELECT 1;", "sql").contains("hl-keyword"));
        assert_eq!(lang_for_skill("Go Concurrency"), "go");
        assert_eq!(lang_for_skill("PostgreSQL"), "sql");
        assert_eq!(lang_for_skill("Google Cloud"), "");
    }
}
