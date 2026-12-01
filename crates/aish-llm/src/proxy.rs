//! The one proxy policy for every outgoing request (ureq does not read the
//! environment itself): `HTTPS_PROXY` / `HTTP_PROXY` by scheme, `ALL_PROXY` as
//! the fallback, `NO_PROXY` (hosts, `.suffixes`, `*`, IPv4 CIDR). Loopback is
//! always direct.

use std::net::{IpAddr, Ipv4Addr};

/// The shell's view of exported variables (aish is bash's parent, so it never
/// sees `export`): name -> value, `None` = unset there. Consulted before the
/// process environment. Values are never logged.
static VIEW: std::sync::Mutex<Option<std::collections::HashMap<String, Option<String>>>> =
    std::sync::Mutex::new(None);

/// Merge the shell's report into the view.
pub fn set_env_view(updates: impl IntoIterator<Item = (String, Option<String>)>) {
    VIEW.lock()
        .unwrap_or_else(|e| e.into_inner())
        .get_or_insert_with(Default::default)
        .extend(updates);
}

/// `name` as the shell sees it, else as aish's own environment has it.
pub fn env_var(name: &str) -> Option<String> {
    let v = VIEW.lock().unwrap_or_else(|e| e.into_inner());
    match v.as_ref().and_then(|m| m.get(name)) {
        Some(x) => x.clone(),
        None => std::env::var(name).ok(),
    }
}

/// The proxy URL for `url` given an environment lookup, or `None` for direct.
fn choose(get: impl Fn(&str) -> Option<String>, url: &str) -> Option<String> {
    let get = |k: &str| {
        get(k)
            .or_else(|| get(&k.to_ascii_uppercase()))
            .filter(|v| !v.is_empty())
    };
    let u = url::Url::parse(url).ok()?;
    let host = u.host_str()?.trim_matches(['[', ']']);
    if host == "localhost"
        || host.ends_with(".localhost")
        || host.parse::<IpAddr>().is_ok_and(|a| a.is_loopback())
    {
        return None;
    }
    let skip = get("no_proxy").is_some_and(|l| {
        l.split(',').map(str::trim).any(|e| {
            if let Some((net, bits)) = e.split_once('/') {
                return in_cidr(host, net, bits);
            }
            let e = e.trim_start_matches("*.").trim_start_matches('.');
            e == "*" || (!e.is_empty() && (host == e || host.ends_with(&format!(".{e}"))))
        })
    });
    if skip {
        return None;
    }
    let p = if u.scheme() == "https" {
        get("https_proxy")
    } else {
        get("http_proxy")
    };
    p.or_else(|| get("all_proxy"))
}

/// IPv4 `host` inside `net/bits` (anything else: no match).
fn in_cidr(host: &str, net: &str, bits: &str) -> bool {
    let (Ok(h), Ok(n), Ok(b)) = (
        host.parse::<Ipv4Addr>(),
        net.parse::<Ipv4Addr>(),
        bits.parse::<u32>(),
    ) else {
        return false;
    };
    let mask = u32::MAX.checked_shl(32 - b.min(32)).unwrap_or(0);
    u32::from(h) & mask == u32::from(n) & mask
}

/// The proxy URL for requests to `url`, as configured (the key of a kept agent).
pub(crate) fn proxy_spec(url: &str) -> Option<String> {
    choose(env_var, url)
}

/// The proxy for requests to `url` (credentials in the proxy URL work).
pub fn proxy_for(url: &str) -> Option<ureq::Proxy> {
    ureq::Proxy::new(choose(env_var, url)?).ok()
}

/// `b` with the proxy for `url` set. An agent carries one proxy, so build one
/// per target host (a redirect to another host needs a fresh one).
pub fn agent_for(b: ureq::AgentBuilder, url: &str) -> ureq::AgentBuilder {
    match proxy_for(url) {
        Some(p) => b.proxy(p),
        None => b,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pick(env: &[(&str, &str)], url: &str) -> Option<String> {
        choose(
            |k| {
                env.iter()
                    .find(|(n, _)| *n == k)
                    .map(|(_, v)| v.to_string())
            },
            url,
        )
    }

    #[test]
    fn per_scheme_and_fallback() {
        let e = [
            ("https_proxy", "http://s:1"),
            ("HTTP_PROXY", "http://p:2"),
            ("ALL_PROXY", "http://a:3"),
        ];
        assert_eq!(pick(&e, "https://x.org/").as_deref(), Some("http://s:1"));
        assert_eq!(pick(&e, "http://x.org/").as_deref(), Some("http://p:2"));
        let all = [("ALL_PROXY", "http://a:3")];
        assert_eq!(pick(&all, "https://x.org/").as_deref(), Some("http://a:3"));
        assert_eq!(pick(&[], "http://x.org/"), None);
    }

    #[test]
    fn no_proxy_matches() {
        let e = |np| [("HTTP_PROXY", "http://p:2"), ("NO_PROXY", np)];
        let direct = |np, url| pick(&e(np), url).is_none();
        assert!(direct("example.org", "http://example.org/"));
        assert!(direct("example.org", "http://a.example.org/"));
        assert!(direct(".example.org", "http://a.example.org/"));
        assert!(!direct("example.org", "http://notexample.org/"));
        assert!(direct("*", "http://anything.net/"));
        assert!(direct("10.0.0.0/8", "http://10.1.2.3:8080/"));
        assert!(!direct("10.0.0.0/8", "http://11.0.0.1/"));
        assert!(direct("a.org, b.org", "http://b.org/"));
    }

    #[test]
    fn loopback_always_direct() {
        let e = [("HTTP_PROXY", "http://p:2"), ("HTTPS_PROXY", "http://p:2")];
        for u in [
            "http://127.0.0.1:8080/v1",
            "http://127.5.5.5/",
            "http://localhost/",
            "https://[::1]:9/",
        ] {
            assert_eq!(pick(&e, u), None, "{u}");
        }
    }

    #[test]
    fn cidr() {
        assert!(in_cidr("10.1.2.3", "10.0.0.0", "8"));
        assert!(!in_cidr("11.0.0.1", "10.0.0.0", "8"));
        assert!(!in_cidr("example.com", "10.0.0.0", "8"));
    }

    #[test]
    fn credentials_accepted() {
        assert!(ureq::Proxy::new("http://user:pass@proxy.example:3128").is_ok());
    }

    #[test]
    fn shell_view_wins_and_unset_means_unset() {
        std::env::set_var("VIEW_T_HOME", "own");
        assert_eq!(env_var("VIEW_T_HOME").as_deref(), Some("own"));
        set_env_view([
            ("VIEW_T_HOME".into(), None),
            ("VIEW_T_NEW".into(), Some("v".into())),
        ]);
        assert_eq!(env_var("VIEW_T_HOME"), None);
        assert_eq!(env_var("VIEW_T_NEW").as_deref(), Some("v"));
    }
}
