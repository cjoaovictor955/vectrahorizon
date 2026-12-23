//! Baseline protection for Google advertising and measurement requests.
//! Keep search and ordinary content available. Filter data and adblock site
//! exceptions cannot turn collection back on.
use url::Url;

pub(crate) const BLOCKED: &str = "Rastreador bloqueado pela proteção de privacidade.";

// Dedicated endpoints only. Never deny all of google.com, gstatic.com or
// googleapis.com: they also serve search, fonts, authentication and maps.
const TRACKERS: &[&str] = &[
    "2mdn.net",
    "admob.com",
    "adtrafficquality.google",
    "app-measurement.com",
    "crashlytics.com",
    "dartsearch.net",
    "doubleclick.com",
    "doubleclick.net",
    "google-analytics.com",
    "googleadservices.com",
    "googleoptimize.com",
    "googlesyndication.com",
    "googletagmanager.com",
    "googletagservices.com",
    "googletraveladservices.com",
    "imasdk.googleapis.com",
    "pagead2.google.com",
    "www-google-analytics.l.google.com",
];

fn subdomain_of(host: &str, root: &str) -> bool {
    host == root || host.strip_suffix(root).is_some_and(|s| s.ends_with('.'))
}

// A fixed prefix followed by a Google search country suffix, never a name
// containing "google" somewhere in the path, query string or another domain.
fn regional(host: &str, prefix: &str) -> bool {
    let Some(suffix) = host.strip_prefix(prefix) else {
        return false;
    };
    if matches!(suffix, "com" | "cat") {
        return true;
    }
    let cc = suffix
        .strip_prefix("com.")
        .or_else(|| suffix.strip_prefix("co."))
        .unwrap_or(suffix);
    cc.len() == 2 && cc.as_bytes().iter().all(u8::is_ascii_alphabetic)
}

pub(crate) fn blocked_host(host: &str) -> bool {
    if host.bytes().any(|b| b.is_ascii_uppercase()) {
        return blocked_host(&host.to_ascii_lowercase());
    }
    let host = host.trim_end_matches('.');
    regional(host, "adservice.google.") || TRACKERS.iter().any(|s| subdomain_of(host, s))
}

fn endpoint(host: &str, path: &str) -> bool {
    if blocked_host(host) {
        return true;
    }
    let host = host.trim_end_matches('.');
    if regional(host, "www.google.") || regional(host, "google.") || host == "analytics.google.com"
    {
        let clean = percent_encoding::percent_decode_str(path).decode_utf8_lossy();
        return [
            "/pagead",
            "/ccm/collect",
            "/g/collect",
            "/collect",
            "/ads/measurement",
            "/ads/ga-audiences",
            "/ads/conversion",
            "/gen_204",
            "/client_204",
            "/j/collect",
            "/mp/collect",
        ]
        .iter()
        .any(|p| {
            clean
                .strip_prefix(p)
                .is_some_and(|s| s.is_empty() || s.starts_with('/'))
        });
    }
    (host == "play.google.com" && path == "/log")
        || (subdomain_of(host, "youtube.com") && path.starts_with("/api/stats/"))
}

pub(crate) fn check(url: &Url) -> Result<(), &'static str> {
    if url.host_str().is_some_and(|h| endpoint(h, url.path())) {
        Err(BLOCKED)
    } else {
        Ok(())
    }
}

// WebView2 already supplies canonical URIs. Avoid allocating or copying the
// full URL for each ordinary subresource. Reparse noncanonical authorities.
pub(crate) fn blocked_request(uri: &str) -> bool {
    let Some((_, rest)) = uri.split_once("://") else {
        return false;
    };
    let authority = rest.split(['/', '?', '#']).next().unwrap_or("");
    if authority.is_empty()
        || authority.contains(['%', '@', '\\', '['])
        || !authority.is_ascii()
        || authority
            .bytes()
            .any(|c| c.is_ascii_control() || c.is_ascii_uppercase())
    {
        return Url::parse(uri).is_ok_and(|url| check(&url).is_err());
    }
    let host = authority
        .split_once(':')
        .map_or(authority, |(host, _)| host);
    let path = rest[authority.len()..]
        .split(['?', '#'])
        .next()
        .unwrap_or("");
    endpoint(host, path)
}

/// Supplemental negative mappings for speculative lookups. Custom DNS already
/// disables local resolution and checks names and CNAMEs in the bridge.
pub(crate) fn resolver_rules() -> &'static str {
    use std::{fmt::Write, sync::OnceLock};
    static ARG: OnceLock<String> = OnceLock::new();
    ARG.get_or_init(|| {
        let mut maps = String::from("--host-resolver-rules=\"");
        for name in TRACKERS
            .iter()
            .copied()
            .chain(["adservice.google.com", "adservice.google.com.br"])
        {
            if !maps.ends_with('"') {
                maps.push_str(", ");
            }
            write!(maps, "MAP {name} ~NOTFOUND, MAP *.{name} ~NOTFOUND").expect("String");
        }
        maps.push('"');
        maps
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn tracking_targets_use_label_boundaries_and_resolver_denials() {
        for root in TRACKERS {
            assert!(blocked_host(root), "{root}");
            assert!(blocked_host(&format!("a.{root}.")), "{root}");
            assert!(resolver_rules().contains(&format!("MAP *.{root} ~NOTFOUND")));
        }
        for s in [
            "https://www.Google-Analytics.com.:443/g/collect",
            "https://%67oogletagmanager.com/gtm.js",
            "wss://ad.doubleclick.net/ping",
            "https://www.googlesyndication.com/",
            "https://adservice.google.com.br/adsid",
            "https://www.google.co.uk/pagead/a",
            "https://www.google.com/ccm/collect?secret",
            "https://www.google.com/g/%63ollect",
            "https://youtube.com/api/stats/watchtime",
            "https://www.google.com.br/gen_204?x",
            "https://other.com@tracker.doubleclick.net/test",
            "https://analytics.google.com/g/collect",
        ] {
            assert!(blocked_request(s), "{s}");
            assert!(check(&Url::parse(s).unwrap()).is_err(), "{s}");
        }
    }
    #[test]
    fn search_google_content_and_unrelated_hosts_remain_usable() {
        for s in [
            "https://www.google.com/search?q=doubleclick.net",
            "https://www.google.com.br/",
            "https://maps.google.co.uk/",
            "https://accounts.google.com/",
            "https://fonts.googleapis.com/css",
            "https://www.google.com/recaptcha/api.js",
            "https://www.youtube.com/watch?v=example",
            "https://www.gstatic.com/",
            "https://dns.google/",
            "https://youtube.com/api/statsarchive/",
            "https://notgoogle-analytics.com/",
            "https://doubleclick.net.example.org/",
            "https://site.test/?u=https://google-analytics.com",
            "http://localhost:8877",
            "https://google.com.example.net/pagead",
            "https://doubleclick.net@example.net/",
            "http://[::1]:3000/",
        ] {
            assert!(!blocked_request(s), "{s}");
            assert!(check(&Url::parse(s).unwrap()).is_ok(), "{s}");
        }
        assert!(check(&crate::address::resolve("teste #1").unwrap()).is_ok());
    }
}
