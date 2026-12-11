//! Lightweight Editorial Reader Mode article extractor (`Alt+R`).
//!
//! Strips scripts, styles, navigation chrome, and boilerplate from HTML documents
//! to produce a clean `ReaderArticle` ready for 68ch editorial serif rendering.

use helios_core::ReaderArticle;

/// Extracts a clean `ReaderArticle` from raw HTML without external DOM dependencies.
#[must_use]
pub fn extract_reader_article(source_url: &str, html: &str) -> ReaderArticle {
    let cleaned = strip_tag_blocks(html, "script");
    let cleaned = strip_tag_blocks(&cleaned, "style");
    let cleaned = strip_tag_blocks(&cleaned, "nav");
    let cleaned = strip_tag_blocks(&cleaned, "footer");

    let title = extract_first_tag_text(&cleaned, "h1")
        .or_else(|| extract_first_tag_text(&cleaned, "title"))
        .unwrap_or_else(|| String::from(source_url));

    let mut paragraphs = Vec::new();
    let lower = cleaned.to_ascii_lowercase();
    let mut cursor = 0usize;
    while let Some(rel_start) = lower[cursor..].find("<p") {
        let tag_open = cursor + rel_start;
        let Some(rel_gt) = cleaned[tag_open..].find('>') else {
            break;
        };
        let content_start = tag_open + rel_gt + 1;
        let Some(rel_close) = lower[content_start..].find("</p>") else {
            break;
        };
        let content_end = content_start + rel_close;
        let text = normalize_whitespace(&strip_html_tags(&cleaned[content_start..content_end]));
        if text.len() >= 24 {
            paragraphs.push(text);
        }
        cursor = content_end + 4;
    }

    if paragraphs.is_empty() {
        let fallback = normalize_whitespace(&strip_html_tags(&cleaned));
        if !fallback.is_empty() {
            paragraphs.push(fallback);
        }
    }

    ReaderArticle {
        title,
        byline: None,
        source_url: source_url.to_string(),
        paragraphs,
    }
}

fn strip_tag_blocks(input: &str, tag: &str) -> String {
    let open_pat = format!("<{tag}");
    let close_pat = format!("</{tag}>");
    let mut out = String::with_capacity(input.len());
    let lower = input.to_ascii_lowercase();
    let mut cursor = 0usize;

    while let Some(rel_start) = lower[cursor..].find(&open_pat) {
        let start = cursor + rel_start;
        out.push_str(&input[cursor..start]);
        if let Some(rel_end) = lower[start..].find(&close_pat) {
            cursor = start + rel_end + close_pat.len();
        } else {
            cursor = input.len();
            break;
        }
    }
    if cursor < input.len() {
        out.push_str(&input[cursor..]);
    }
    out
}

fn extract_first_tag_text(input: &str, tag: &str) -> Option<String> {
    let lower = input.to_ascii_lowercase();
    let open_pat = format!("<{tag}");
    let close_pat = format!("</{tag}>");
    let start = lower.find(&open_pat)?;
    let gt = input[start..].find('>')? + start + 1;
    let end = lower[gt..].find(&close_pat)? + gt;
    let text = normalize_whitespace(&strip_html_tags(&input[gt..end]));
    if text.is_empty() { None } else { Some(text) }
}

fn strip_html_tags(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut inside_tag = false;
    for ch in input.chars() {
        match ch {
            '<' => inside_tag = true,
            '>' => {
                inside_tag = false;
                out.push(' ');
            }
            _ if !inside_tag => out.push(ch),
            _ => {}
        }
    }
    out.replace("&amp;", "&")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&#39;", "'")
        .replace("&nbsp;", " ")
}

fn normalize_whitespace(input: &str) -> String {
    input.split_whitespace().collect::<Vec<_>>().join(" ")
}

#[cfg(test)]
mod tests {
    use super::extract_reader_article;

    #[test]
    fn extracts_clean_title_and_paragraphs_stripping_scripts_and_nav() {
        let html = r#"
            <html><head><title>Ignored Title</title><style>body{color:red}</style></head>
            <body>
                <nav><p>Menu item that should never appear in reader mode</p></nav>
                <article>
                    <h1>Designing Ultra-Low-RAM Browsers</h1>
                    <script>alert('ads')</script>
                    <p>Helios keeps idle memory around 16 MB by lazy-booting CEF on demand.</p>
                    <p>Lock-free request filtering runs synchronously on the IO thread without stalling frames.</p>
                </article>
                <footer><p>Copyright footer omitted cleanly from article text.</p></footer>
            </body></html>
        "#;

        let article = extract_reader_article("https://helios.dev/blog/low-ram", html);
        assert_eq!(article.title, "Designing Ultra-Low-RAM Browsers");
        assert_eq!(article.paragraphs.len(), 2);
        assert!(article.paragraphs[0].contains("16 MB"));
        assert!(article.paragraphs[1].contains("Lock-free"));
    }
}
