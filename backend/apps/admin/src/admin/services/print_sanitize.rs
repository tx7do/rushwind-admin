//! HTML sanitization before print rendering (headless Chrome) — P1-11,
//! the reference print_template_sanitize.go semantics.
//!
//! RenderPdf accepts arbitrary user HTML straight into Chromium
//! (about:blank + set_content):
//! - an `<iframe src="http://169.254.169.254/latest/meta-data/">` response
//!   renders into the PDF handed back to the attacker — a readable SSRF
//!   primitive sweeping cloud metadata and intranet HTTP services in one go;
//!
//! Disposition: script/embed elements and event attributes strip wholesale;
//! resource URLs pointing at private/loopback/link-local/metadata addresses
//! **reject** (an Err — the caller answers 400, no silent rewrite). The URL
//! adjudication face shares the agent HTTP node's source

use lol_html::{element, HtmlRewriter, Settings};

/// The elements stripped wholesale before rendering: the script-execution
/// and sub-resource-load faces. iframe is the main SSRF read-back channel;
/// link/meta stylesheets/CSP overrides are unnecessary in print; base moves
/// relative URL resolution and strips with them.
fn is_strip_element(tag: &str) -> bool {
    matches!(
        tag,
        "script"
            | "iframe"
            | "frame"
            | "frameset"
            | "object"
            | "embed"
            | "applet"
            | "link"
            | "meta"
            | "base"
    )
}

/// The element/attribute pairs needing URL checks (other elements' src/href judged per tag).
fn is_url_attribute(tag: &str, attr: &str) -> bool {
    match tag {
        "a" | "area" => attr == "href",
        "img" | "audio" | "source" | "input" => attr == "src",
        "video" => attr == "src" || attr == "poster",
        "form" => attr == "action",
        "td" | "table" | "tr" | "th" | "thead" | "tbody" | "tfoot" | "body" => attr == "background",
        // SVG
        "image" | "use" | "feimage" => attr == "href",
        _ => false,
    }
}

/// The scheme-shape probe (the Go url.Parse judgment): a
/// `[a-zA-Z][a-zA-Z0-9+.-]*:` prefix is an absolute URL; the rest
fn detect_scheme(raw: &str) -> Option<String> {
    let bytes = raw.as_bytes();
    if bytes.is_empty() || !bytes[0].is_ascii_alphabetic() {
        return None;
    }
    let mut i = 1;
    while i < bytes.len() {
        let b = bytes[i];
        if b == b':' {
            return Some(raw[..i].to_ascii_lowercase());
        }
        if !(b.is_ascii_alphanumeric() || b == b'+' || b == b'-' || b == b'.') {
            return None;
        }
        i += 1;
    }
    None
}

/// Validates a resource URL (the checkPrintResourceURL semantics):
/// - a non-http(s) absolute scheme (javascript:/data:/vbscript:/file: et al) always rejects;
/// - a relative URL cannot resolve against the about:blank origin (it never
///   opened anyway) and passes;
fn check_resource_url(raw: &str) -> Result<(), String> {
    let raw = raw.trim();
    if raw.is_empty() {
        return Ok(());
    }
    let Some(scheme) = detect_scheme(raw) else {
        // The "//host/x" form (protocol-relative): the reference parses an
        // empty scheme + host → falls into the scheme check and rejects; other
        if raw.starts_with("//") {
            return Err("blocked url scheme \"\"".into());
        }
        return Ok(());
    };
    if scheme != "http" && scheme != "https" {
        return Err(format!("blocked url scheme {scheme:?}"));
    }
    let u = reqwest::Url::parse(raw).map_err(|_| format!("invalid resource url {raw:?}"))?;
    let host = u.host_str().unwrap_or_default().to_string();
    if host.is_empty() {
        return Err(format!("invalid resource url {raw:?}"));
    }
    if super::net_guard::is_blocked_host(&host) {
        return Err(format!(
            "blocked resource host {host:?} (private/loopback/metadata)"
        ));
    }
    if host.parse::<std::net::IpAddr>().is_err() {
        use std::net::ToSocketAddrs as _;
        let addrs: Vec<std::net::SocketAddr> = (host.as_str(), 80)
            .to_socket_addrs()
            .map_err(|_| format!("cannot resolve resource host {host:?}"))?
            .collect();
        for a in &addrs {
            if super::net_guard::is_blocked_ip(&a.ip()) {
                return Err(format!(
                    "blocked resource host {host:?} (resolves to private address)"
                ));
            }
        }
    }
    Ok(())
}

/// The CSS resource-address face (the reference print_template_sanitize_css.go):
/// style text (style elements, style attributes, SVG paint attributes) carries
/// the same load-triggering spellings as element URL attributes — url(...),
/// src(...), @import "..." and image-set() strings. Comments are stripped and
/// escapes are unescaped first so a `\75rl(` spelling cannot slip past.
fn check_print_css(css: &str) -> Result<(), String> {
    static CSS_COMMENT: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
    static CSS_ESCAPE: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
    static CSS_URL: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
    static CSS_IMAGE_SET: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
    static CSS_STRING: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
    let comment = CSS_COMMENT.get_or_init(|| regex::Regex::new(r"(?s)/\*.*?(?:\*/|$)").unwrap());
    let escape = CSS_ESCAPE.get_or_init(|| {
        regex::Regex::new(r"\\([0-9a-fA-F]{1,6})[ \t\r\n\f]?|\\([^0-9a-fA-F])").unwrap()
    });
    let url = CSS_URL.get_or_init(|| {
        regex::Regex::new(
            r#"(?i)(?:\b(?:url|src)\s*\(\s*|@import\s*)(?:"([^"]*)"|'([^']*)'|([^"'()\s;]+))"#,
        )
        .unwrap()
    });
    let image_set =
        CSS_IMAGE_SET.get_or_init(|| regex::Regex::new(r"(?i)image-set\s*\(([^;}]*)").unwrap());
    let string = CSS_STRING.get_or_init(|| regex::Regex::new(r#""([^"]*)"|'([^']*)'"#).unwrap());

    let stripped = comment.replace_all(css, "");
    for text in [unescape_css(css, escape), unescape_css(&stripped, escape)] {
        let mut targets: Vec<String> = Vec::new();
        for caps in url.captures_iter(&text) {
            let g = |i: usize| caps.get(i).map(|m| m.as_str()).unwrap_or_default();
            targets.push(format!("{}{}{}", g(1), g(2), g(3)));
        }
        for set in image_set.captures_iter(&text) {
            for caps in string.captures_iter(&set[1]) {
                let g = |i: usize| caps.get(i).map(|m| m.as_str()).unwrap_or_default();
                targets.push(format!("{}{}", g(1), g(2)));
            }
        }
        for target in targets {
            if target.trim().to_lowercase().starts_with("data:") {
                continue; // inline data makes no request
            }
            check_resource_url(&target)?;
        }
    }
    Ok(())
}

/// The CSS escape mirror (unescapeCSS): `\41 ` → "A", `\a` → "a"; a code the
/// platform cannot map to a char reads as the replacement character.
fn unescape_css(css: &str, escape: &regex::Regex) -> String {
    escape
        .replace_all(css, |caps: &regex::Captures| {
            let m = caps.get(0).unwrap().as_str();
            let digits = m[1..].trim_end_matches([' ', '\t', '\r', '\n', '\u{c}']);
            match u32::from_str_radix(digits, 16)
                .ok()
                .and_then(char::from_u32)
            {
                Some(ch) => ch.to_string(),
                // A code outside the char map (Go's string(rune(code)) face)
                // reads as the replacement character; anything else is the
                // literal escape remainder (`\z` → "z", `\ ` → " ").
                None if u32::from_str_radix(digits, 16).is_ok() => "\u{FFFD}".to_string(),
                None => m[1..].to_string(),
            }
        })
        .into_owned()
}

/// The `<style>` element bodies of the raw input (a validation-side scan —
/// the rewriter below still emits; this only judges the CSS text).
fn style_blocks(input: &str) -> Vec<&str> {
    let lower = input.to_ascii_lowercase();
    let mut out = Vec::new();
    let mut cursor = 0usize;
    while let Some(rel) = lower[cursor..].find("<style") {
        let tag_start = cursor + rel;
        let Some(gt) = lower[tag_start..].find('>') else {
            break;
        };
        let content_start = tag_start + gt + 1;
        match lower[content_start..].find("</style") {
            Some(end) => {
                out.push(&input[content_start..content_start + end]);
                cursor = content_start + end;
            }
            None => {
                out.push(&input[content_start..]);
                break;
            }
        }
    }
    out
}

/// Sanitizes user HTML and answers the Chromium-safe version. An Err means
/// forbidden content was found (the caller should answer 400, not rewrite silently).
pub fn sanitize_print_html(input: &str) -> Result<String, String> {
    // CSS resource addresses in style element bodies judge first.
    for block in style_blocks(input) {
        check_print_css(block)?;
    }
    let blocked: std::cell::RefCell<Option<String>> = std::cell::RefCell::new(None);
    let mut output = Vec::with_capacity(input.len());
    {
        let mut rewriter = HtmlRewriter::new(
            Settings {
                element_content_handlers: vec![element!("*", |el| {
                    let tag = el.tag_name().to_ascii_lowercase();
                    if is_strip_element(&tag) {
                        el.remove();
                        return Ok(());
                    }
                    // Event handlers and srcset always strip; URL attributes validate one by one
                    let mut to_remove: Vec<String> = Vec::new();
                    for attr in el.attributes() {
                        let name = attr.name().to_ascii_lowercase();
                        if name.starts_with("on") || name == "srcset" {
                            to_remove.push(name);
                            continue;
                        }
                        if is_url_attribute(&tag, &name) {
                            let value = attr.value();
                            if let Err(err) = check_resource_url(&value) {
                                blocked.replace(Some(err));
                                return Ok(());
                            }
                        } else {
                            // style and the SVG paint attributes (fill/filter/
                            // mask et al) all carry url(...) — every remaining
                            // attribute value goes through the CSS face.
                            let value = attr.value();
                            if let Err(err) = check_print_css(&value) {
                                blocked.replace(Some(err));
                                return Ok(());
                            }
                        }
                    }
                    for name in to_remove {
                        el.remove_attribute(&name);
                    }
                    Ok(())
                })],
                ..Settings::default()
            },
            |c: &[u8]| output.extend_from_slice(c),
        );
        rewriter
            .write(input.as_bytes())
            .map_err(|e| format!("printrender: sanitizer: {e}"))?;
        rewriter
            .end()
            .map_err(|e| format!("printrender: sanitizer end: {e}"))?;
    }
    if let Some(err) = blocked.into_inner() {
        return Err(err);
    }
    Ok(String::from_utf8_lossy(&output).into_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scheme_detection_mirrors_go_url_parse() {
        // A letter start + [A-Za-z0-9+.-]* makes a scheme; the rest is a relative form
        assert_eq!(detect_scheme("https://a").as_deref(), Some("https"));
        assert_eq!(
            detect_scheme("javascript:alert(1)").as_deref(),
            Some("javascript")
        );
        assert_eq!(detect_scheme("DATA:text/html,x").as_deref(), Some("data"));
        assert_eq!(detect_scheme("a+b-c.d:x").as_deref(), Some("a+b-c.d"));
        assert!(detect_scheme("/path/x").is_none());
        assert!(detect_scheme("pic.png").is_none());
        assert!(detect_scheme("#frag").is_none());
        assert!(detect_scheme("//host/x").is_none());
        assert!(detect_scheme("1abc:x").is_none()); // a leading digit is not a scheme
        assert!(detect_scheme("").is_none());
    }

    #[test]
    fn strip_elements_and_event_handlers() {
        let out = sanitize_print_html(
            r#"<html><head><script>alert(1)</script><meta charset="utf-8"></head>
               <body onload="steal()"><p onclick="x()">hi</p>
               <iframe src="http://10.0.0.1/"></iframe></body></html>"#,
        )
        .unwrap();
        assert!(!out.contains("script"), "{out}");
        assert!(!out.contains("alert"), "{out}");
        assert!(!out.contains("meta"), "{out}");
        assert!(!out.contains("iframe"), "{out}");
        assert!(!out.contains("onload"), "{out}");
        assert!(!out.contains("onclick"), "{out}");
        assert!(out.contains("hi"), "{out}"); // body text preserved
    }

    #[test]
    fn dangerous_schemes_rejected_not_rewritten() {
        for html in [
            r#"<a href="javascript:alert(1)">x</a>"#,
            r#"<img src="data:text/html;base64,PHNjcmlwdD4=">"#,
            r#"<a href="vbscript:x">y</a>"#,
        ] {
            assert!(
                sanitize_print_html(html).is_err(),
                "{html} must be rejected"
            );
        }
    }

    #[test]
    fn private_hosts_rejected() {
        for html in [
            r#"<img src="http://127.0.0.1/secret.png">"#,
            r#"<img src="http://169.254.169.254/latest/meta-data/">"#,
            r#"<a href="http://10.0.0.5/intranet">link</a>"#,
            r#"<img src="http://printer.local/x.png">"#,
        ] {
            let err = sanitize_print_html(html).unwrap_err();
            assert!(
                err.contains("blocked resource host") || err.contains("blocked url scheme"),
                "{html}: {err}"
            );
        }
    }

    #[test]
    fn relative_urls_and_public_hosts_pass() {
        sanitize_print_html(
            r#"<img src="/static/logo.png"><img src="pic.png"><a href="/next">n</a>"#,
        )
        .unwrap();
        // A public domain (does a resolution failure pass the failure path? — no, resolution failure rejects)
        // This test only locks the relative form and the parameter checks; no real network resolution happens
    }

    #[test]
    fn srcset_stripped_and_clean_doc_roundtrips() {
        let out = sanitize_print_html(
            r#"<img src="/a.png" srcset="/a.png 2x" alt="logo"><table background="/bg.png"><tr><td>c</td></tr></table>"#,
        )
        .unwrap();
        assert!(!out.contains("srcset"), "{out}");
        assert!(out.contains("/a.png"), "{out}");
        assert!(out.contains("background"), "{out}"); // a legal URL attribute survives
    }

    /// The CSS resource-address face (the reference 50825ecfc semantics):
    /// style text loads like element URL attributes and is judged the same.
    #[test]
    fn css_resource_addresses_rejected() {
        for html in [
            // style attribute
            r#"<p style="background:url(http://127.0.0.1/x.png)">t</p>"#,
            // style element
            r#"<style>p { background-image: url("http://10.0.0.5/x") }</style><p>t</p>"#,
            // @import spelling
            r#"<style>@import 'http://169.254.169.254/latest/meta-data/';</style>"#,
            // escaped \75rl( spelling cannot slip past
            r#"<style>a { background: \75rl(http://127.0.0.1/x) }</style>"#,
            // SVG paint attributes and the image href
            r#"<svg><rect fill="url(http://127.0.0.1/x)"/></svg>"#,
            r#"<svg><image href="http://127.0.0.1/x"/></svg>"#,
        ] {
            assert!(
                sanitize_print_html(html).is_err(),
                "{html} must be rejected"
            );
        }
    }

    #[test]
    fn css_inline_data_passes() {
        // The reference checks BOTH the raw and the comment-stripped text, so
        // a URL cannot hide in a comment — only inline data: is exempt.
        sanitize_print_html(
            r#"<style>/* a plain comment */
               p { background: url(data:image/png;base64,AAAA) }</style>
               <p style="color:red">t</p>"#,
        )
        .unwrap();
        assert!(sanitize_print_html(
            r#"<style>/* url(http://127.0.0.1/inside-a-comment) */ p {}</style>"#
        )
        .is_err());
    }

    /// The SVG resource elements join the URL-attribute face.
    #[test]
    fn svg_use_and_feimage_href_checked() {
        for html in [
            r#"<svg><use href="http://127.0.0.1/x"/></svg>"#,
            r#"<svg><feimage href="http://127.0.0.1/x"/></svg>"#,
        ] {
            assert!(
                sanitize_print_html(html).is_err(),
                "{html} must be rejected"
            );
        }
    }
}
