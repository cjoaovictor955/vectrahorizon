use url::Url;

pub(crate) fn web_url(raw: &str) -> Result<Url, ()> {
    let (_, authority) = raw.split_once("://").ok_or(())?;
    let host = authority.split(['/', '?', '#']).next().ok_or(())?;
    if host.is_empty()
        || host.contains(['@', '\\'])
        || host.contains(char::is_whitespace)
        || raw.chars().any(char::is_control)
    {
        return Err(());
    }
    let url = Url::parse(raw).map_err(|_| ())?;
    if matches!(url.scheme(), "https" | "http")
        && url.has_host()
        && url.username().is_empty()
        && url.password().is_none()
    {
        Ok(url)
    } else {
        Err(())
    }
}

pub fn allowed(raw: &str) -> bool {
    web_url(raw).is_ok()
}

// A dropped string is never a search query, executable path or a command.
pub fn dropped(raw: &str, private: bool) -> Option<Url> {
    if raw.len() > 16_384
        || raw.contains('\\')
        || raw.chars().any(|c| c.is_control() || c.is_whitespace())
    {
        return None;
    }
    let target = web_url(raw).ok()?;
    if private && target.scheme() != "https" {
        return None;
    }
    Some(target)
}

pub fn resolve(text: &str) -> Result<Url, ()> {
    let raw = text.trim();
    if raw.is_empty()
        || raw.starts_with('/')
        || raw.contains(['\0', '\\'])
        || raw.chars().any(char::is_control)
    {
        return Err(());
    }
    if raw
        .get(..8)
        .is_some_and(|s| s.eq_ignore_ascii_case("https://"))
        || raw
            .get(..7)
            .is_some_and(|s| s.eq_ignore_ascii_case("http://"))
    {
        return web_url(raw);
    }
    let host = raw.split(['/', '?', '#']).next().ok_or(())?;
    let bare = host.split(':').next().ok_or(())?;
    let looks_like_host =
        bare.contains('.') || bare.eq_ignore_ascii_case("localhost") || host.starts_with('[');
    if !host.contains(char::is_whitespace) {
        if host.contains('@') {
            return Err(());
        }
        if looks_like_host {
            return web_url(&format!("https://{raw}"));
        }
        if host.contains(':')
            && (host.len() == bare.len() + 1
                || !["site", "intitle", "inurl", "filetype"]
                    .iter()
                    .any(|operator| bare.eq_ignore_ascii_case(operator)))
        {
            return Err(());
        }
    }
    let mut google = web_url("https://www.google.com/search")?;
    google.query_pairs_mut().append_pair("q", raw);
    Ok(google)
}

#[cfg(test)]
mod tests {
    #[test]
    fn strict_authority_does_not_restrict_paths() {
        for input in [
            "https://@example.org",
            "https://example.org\\post",
            "https://exa\nmple.org",
        ] {
            assert!(super::web_url(input).is_err());
        }
        assert!(super::web_url("https://example.org/@user?q=um dois").is_ok());
    }

    use super::*;
    #[test]
    fn drops_require_one_explicit_web_address_and_preserve_private_https() {
        for bad in [
            "example.org",
            "a search",
            "file:///c:/a",
            "javascript:alert(1)",
            "data:text/plain,x",
            "https://u:p@site.test/",
            "https://example.com/\nhttps://a.test",
            "https://a.test/\\path",
            "https:///test",
        ] {
            assert!(dropped(bad, false).is_none(), "{bad}");
        }
        assert!(dropped("http://localhost:3000", true).is_none());
        assert!(dropped("http://localhost:3000", false).is_some());
        assert!(dropped(&format!("https://a.test/{}", "a".repeat(16_384)), false).is_none());
        assert_eq!(
            dropped("https://example.org/a?q=a%20b#local", true)
                .unwrap()
                .fragment(),
            Some("local")
        );
    }
    #[test]
    fn regression_standalone_operators_are_searches() {
        for text in [
            "site:example.org",
            "filetype:pdf",
            "INTITLE:Rust",
            "inurl:docs",
        ] {
            let url = resolve(text).unwrap();
            assert_eq!(url.host_str(), Some("www.google.com"));
            assert_eq!(url.query_pairs().next().unwrap().1, text);
        }
        for text in [
            "site://example.org",
            "site:user@host",
            "unknown:abc",
            "file:/host",
        ] {
            assert!(resolve(text).is_err());
        }
    }
    #[test]
    fn search_encodes_parameters() {
        let u = resolve("café & c++ #1").unwrap();
        assert_eq!(
            u.as_str(),
            "https://www.google.com/search?q=caf%C3%A9+%26+c%2B%2B+%231"
        );
    }
    #[test]
    fn prefer_https_and_keep_explicit_port() {
        assert_eq!(
            resolve("example.org/a").unwrap().as_str(),
            "https://example.org/a"
        );
        assert_eq!(
            resolve("http://localhost:5000").unwrap().as_str(),
            "http://localhost:5000/"
        );
        assert_eq!(
            resolve("localhost:3000/test").unwrap().host_str(),
            Some("localhost")
        );
    }
    #[test]
    fn reject_privileged_schemes_credentials_and_bad_urls() {
        for s in [
            "/Users/private/project",
            "//server/share",
            "https:///example.com",
            "file:/secret",
            "C:/users/local",
            "file:///a",
            " javascript:alert(0)",
            "data:text/html,foo",
            "https://good.com@bad.com",
            "https://",
            "edge://settings",
            "a@localhost",
            "https://bad host/",
            "C:\\secreto",
            "a\0b",
            "",
        ] {
            assert!(resolve(s).is_err(), "{s}");
            assert!(!allowed(s));
        }
    }

    #[test]
    fn allows_search_operators_and_ipv6() {
        assert_eq!(
            resolve("site:example.com rust").unwrap().host_str(),
            Some("www.google.com")
        );
        assert_eq!(
            resolve("[::1]:3000").unwrap().as_str(),
            "https://[::1]:3000/"
        );
    }
}
