//! Session preferences. No probing a URL, no loading a page twice, and no
//! interception of form submissions or navigations inside an existing WebView.
use super::transport;
use crate::{Browser, Panel};
use std::collections::HashSet;
use url::Url;

#[derive(Default)]
pub(crate) struct Preferences {
    wikipedia: bool,
    overrides: HashSet<String>,
}

impl Preferences {
    pub(crate) fn factory() -> Self {
        Self {
            wikipedia: true,
            ..Self::default()
        }
    }

    fn enabled(&self, host: &str) -> bool {
        let builtin = self.wikipedia
            && matches!(
                host.strip_suffix(".wikipedia.org"),
                Some("pt" | "en" | "es" | "fr" | "it" | "de" | "ja" | "nl" | "pl" | "ru" | "zh")
            );
        builtin != self.overrides.contains(host)
    }

    pub(crate) fn prefers(&self, url: &Url) -> bool {
        url.domain().is_some_and(|host| self.enabled(host)) && article(url)
    }

    fn toggle(&mut self, host: String) -> crate::Result<()> {
        if !self.overrides.remove(&host) {
            if self.overrides.len() >= 64 {
                return Err("Limite de 64 sites de leitura nesta sessão.".into());
            }
            self.overrides.insert(host);
        }
        Ok(())
    }
}

pub(crate) fn article(url: &Url) -> bool {
    if !transport::allowed(url)
        || url.query().is_some()
        || url.path().contains("%2F")
        || url.path().contains("%2f")
    {
        return false;
    }
    let Ok(path) = percent_encoding::percent_decode_str(url.path()).decode_utf8() else {
        return false;
    };
    if path.contains([':', '%', '?', '#', '\\', ';'])
        || path.contains("//")
        || path.chars().any(char::is_control)
    {
        return false;
    }
    let clean = path.trim_matches('/');
    let parts = clean.split('/');
    if parts.clone().any(|p| {
        matches!(
            p.split('.')
                .next()
                .unwrap_or_default()
                .to_ascii_lowercase()
                .as_str(),
            "" | "login"
                | "entrar"
                | "sair"
                | "logout"
                | "signout"
                | "sign-out"
                | "signin"
                | "sign-in"
                | "auth"
                | "oauth"
                | "oauth2"
                | "account"
                | "conta"
                | "register"
                | "signup"
                | "cadastro"
                | "edit"
                | "editar"
                | "search"
                | "download"
                | "checkout"
                | "admin"
        )
    }) {
        return false;
    }
    let Some(host) = url.domain() else {
        return false;
    };
    if host.ends_with(".wikipedia.org") {
        return clean.starts_with("wiki/") && parts.count() == 2;
    }
    let last = parts.clone().next_back().unwrap_or_default();
    if last.contains('.') && !last.ends_with(".html") && !last.ends_with(".htm") {
        return false;
    }
    match host {
        "docs.rs" => !clean.starts_with("-/") && !clean.starts_with("crate/") && parts.count() >= 3,
        "doc.rust-lang.org" => clean.ends_with(".html") || path.ends_with('/') && !clean.is_empty(),
        "developer.mozilla.org" => clean.contains("/docs/"),
        _ => ["blog/", "articles/", "artigos/", "noticias/"]
            .iter()
            .any(|s| clean.starts_with(s)),
    }
}

impl Browser {
    // None hides the option. Always allow removing a previous choice on that site.
    pub(crate) fn reading_choice(&self) -> Option<(String, bool)> {
        let tab = self.current();
        if tab.private
            || tab.loading
            || self.panel != Panel::Page
            || self.shell.locked()
            || !(tab.page.has_document() || tab.reader.is_some())
        {
            return None;
        }
        let url = Url::parse(&tab.url).ok()?;
        if !transport::allowed(&url) {
            return None;
        }
        let host = url.domain()?;
        let active = self.reading_sites.enabled(host);
        (active || article(&url)).then(|| (host.to_owned(), active))
    }

    pub(crate) fn toggle_reading_choice(&mut self) -> crate::Result<()> {
        let (host, _) = self
            .reading_choice()
            .ok_or("Preferência indisponível neste endereço.")?;
        self.reading_sites.toggle(host)
    }

    pub(crate) fn open_destination(&mut self, url: Url) -> crate::Result<()> {
        let t = self.current();
        if t.reader.is_some() {
            crate::google::check(&url)?;
            return self.exit_reader(Some(url));
        }
        if !t.private
            && t.home()
            && t.view.is_none()
            && !t.awaiting_profile
            && self.reading_sites.prefers(&url)
        {
            let tab = &mut self.tabs[self.active];
            tab.reader = Some(Box::new(super::Reader {
                automatic: true,
                ..Default::default()
            }));
            tab.protected = false;
            return self.read_url(url);
        }
        self.navigate_site(url)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn factory_reading_only_targets_wikipedia_articles_and_can_be_disabled() {
        let mut prefs = Preferences::factory();
        let page = Url::parse("https://pt.wikipedia.org/wiki/Brasil").unwrap();
        assert!(prefs.prefers(&page));
        for other in [
            "https://evil.pt.wikipedia.org/wiki/Rust",
            "https://pt.wikipedia.org.evil.org/wiki/Rust",
            "https://pt.wikipedia.org/wiki/Especial%3AEntrar",
            "https://pt.wikipedia.org/wiki/Brasil?action=edit",
            "https://www.wikipedia.org/wiki/Brasil",
            "https://pt.wikipedia.org/w/index.php",
            "https://docs.rs/tao/latest/tao/",
        ] {
            assert!(!prefs.prefers(&Url::parse(other).unwrap()), "{other}");
        }
        prefs.toggle("pt.wikipedia.org".into()).unwrap();
        assert!(!prefs.prefers(&page));
        assert!(prefs.prefers(&Url::parse("https://en.wikipedia.org/wiki/Brazil").unwrap()));
        prefs.toggle("pt.wikipedia.org".into()).unwrap();
        assert!(prefs.prefers(&page));
    }

    #[test]
    fn automatic_reading_requires_exact_site_and_eligible_path() {
        let url = Url::parse("https://pt.wikipedia.org/wiki/S%C3%A3o_Paulo#História").unwrap();
        let mut prefs = Preferences::default();
        assert!(!prefs.prefers(&url));
        prefs.toggle("pt.wikipedia.org".into()).unwrap();
        assert!(prefs.prefers(&url));
        for dest in [
            "https://en.wikipedia.org/wiki/Rust",
            "https://evil.pt.wikipedia.org/wiki/Rust",
            "https://pt.wikipedia.org.evil.org/wiki/Rust",
            "https://pt.wikipedia.org/wiki/Rust?edit=1",
            "https://pt.wikipedia.org/wiki/Especial%3AEntrar",
            "https://pt.wikipedia.org/wiki/Especial:Entrar",
            "http://pt.wikipedia.org/wiki/Rust",
            "https://pt.wikipedia.org:8443/wiki/Rust",
            "https://user@pt.wikipedia.org/wiki/Rust",
            "https://pt.wikipedia.org/w/index.php",
        ] {
            assert!(!prefs.prefers(&Url::parse(dest).unwrap()), "{dest}");
        }
        prefs.toggle("pt.wikipedia.org".into()).unwrap();
        assert!(!prefs.prefers(&url));
    }

    #[test]
    fn public_documents_are_distinct_from_actions_and_files() {
        for link in [
            "https://docs.rs/tao/latest/tao/",
            "https://docs.rs/wry/latest/wry/struct.WebView.html",
            "https://doc.rust-lang.org/book/",
            "https://developer.mozilla.org/pt-BR/docs/Web/HTML",
            "https://example.org/blog/introducao",
            "https://example.org/noticias/2026/teste",
        ] {
            assert!(article(&Url::parse(link).unwrap()), "{link}");
        }
        for link in [
            "https://example.org/blog/",
            "https://example.org/login",
            "https://example.org/artigos/LOGIN/",
            "https://example.org/blog/%65dit/123",
            "https://example.org/blog/carta.pdf",
            "https://example.org/cart",
            "https://docs.rs/-/releases/search",
            "https://docs.rs/crate/tao/latest/source/",
            "https://example.org/blog/test?token=x",
            "https://example.org/blog/download/file",
            "https://example.org/blog/login.html",
            "https://example.org/noticias/entrar",
            "https://example.org/blog/account;continue=article",
            "https://example.org/blog%2Fpost",
            "https://127.0.0.1/blog/artigo",
            "https://example.org/articles/two%252Flogin",
        ] {
            assert!(!article(&Url::parse(link).unwrap()), "{link}");
        }
    }

    #[test]
    fn choices_are_bounded_and_local_to_the_browser() {
        let url = Url::parse("https://0.example.org/blog/test").unwrap();
        let mut prefs = Preferences::default();
        for i in 0..64 {
            prefs.toggle(format!("{i}.example.org")).unwrap();
        }
        assert!(prefs.toggle("next.example.org".into()).is_err());
        assert!(prefs.prefers(&url));
        assert!(!Preferences::default().prefers(&url));
        prefs.toggle("0.example.org".into()).unwrap();
        prefs.toggle("next.example.org".into()).unwrap();
        assert!(!prefs.prefers(&url));
    }
}
