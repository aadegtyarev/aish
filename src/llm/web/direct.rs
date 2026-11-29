//! Our own page fetch: public hosts only, vetted at connect time, every
//! redirect hop re-checked, size and time limited, no cookies.

use super::html;
use super::ssrf::Vetted;
use super::BODY_CAP;

const MAX_HOPS: usize = 5;
/// Less visible text than this: probably a JS-rendered shell.
const NEAR_EMPTY: usize = 120;

pub struct Page {
    pub text: String,
    /// Near-empty (JS shell): worth trying the next backend.
    pub weak: bool,
}

fn is_text_type(ct: &str) -> bool {
    ct.starts_with("text/") || matches!(ct, "application/json" | "application/xhtml+xml")
}

/// Short reason for a transport error (the resolver's refusal included).
fn reason(e: &ureq::Error) -> String {
    match e {
        ureq::Error::Transport(t) if t.to_string().contains("blocked") => {
            "blocked: not a public address".to_owned()
        }
        _ => super::short_err(e),
    }
}

pub fn fetch(start: &str, allow: &[String]) -> Result<Page, String> {
    let vetted = Vetted {
        allow: allow.to_vec(),
    };
    let mut url = url::Url::parse(start).map_err(|_| "invalid URL".to_owned())?;
    for _ in 0..=MAX_HOPS {
        if !matches!(url.scheme(), "http" | "https") {
            return Err("only http and https URLs are allowed".into());
        }
        if url.host_str().is_none() {
            return Err("URL has no host".into());
        }
        // A proxy resolves the target itself, so vet the target here first;
        // direct requests are vetted by the resolver at connect time.
        let mut b = super::agent_builder().redirects(0);
        if let Some(p) = aish_llm::proxy_for(url.as_str()) {
            let h = url.host_str().unwrap_or("");
            let port = url.port_or_known_default().unwrap_or(80);
            ureq::Resolver::resolve(&vetted, &format!("{h}:{port}"))
                .map_err(|_| "blocked: not a public address".to_owned())?;
            b = b.proxy(p);
        } else {
            b = b.resolver(Vetted {
                allow: allow.to_vec(),
            });
        }
        let resp = b
            .build()
            .get(url.as_str())
            .set(
                "Accept",
                "text/html,text/plain,application/json;q=0.9,*/*;q=0.1",
            )
            .call()
            .map_err(|e| reason(&e))?;
        if (300..400).contains(&resp.status()) {
            let loc = resp.header("location").ok_or("redirect without Location")?;
            url = url
                .join(loc)
                .map_err(|_| "bad redirect target".to_owned())?;
            continue;
        }
        let ct = resp.content_type().to_ascii_lowercase();
        if !is_text_type(&ct) {
            return Err(format!("unsupported content type {ct}"));
        }
        let body = super::read_text(resp, BODY_CAP)?;
        let is_html = ct.contains("html") && !body.trim_start().starts_with(['{', '[']);
        let text = if is_html {
            html::to_text(&body, Some(&url))
        } else {
            body.trim().to_owned()
        };
        let weak = is_html && text.chars().filter(|c| !c.is_whitespace()).count() < NEAR_EMPTY;
        return Ok(Page { text, weak });
    }
    Err("too many redirects".into())
}
