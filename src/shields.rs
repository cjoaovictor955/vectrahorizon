//! One shared network + cosmetic engine per browser. Filter text is data,
//! never JavaScript, a serialized executable cache or a list of new URLs.
mod catalog;
mod compiled;
mod hooks;
pub(crate) mod https;
mod neutral;
mod service;
pub use hooks::{Page, take_workers};
pub use service::{Service, Update};

use adblock::{
    Engine, FilterSet,
    cosmetic_filter_cache::UrlSpecificResources,
    lists::ParseOptions,
    request::Request,
    url_parser::{RequestUrl, parse_url},
};
#[cfg(feature = "dev-mcp")]
use std::path::Path;
use url::Url;

const BUILTIN: &str = r"
||doubleclick.net^$third-party
||googlesyndication.com^$third-party
||googleadservices.com^$third-party
||google-analytics.com^$third-party
||adnxs.com^$third-party
||scorecardresearch.com^$third-party
||connect.facebook.net/en_US/fbevents.js
||facebook.com/tr^$third-party
||clarity.ms^$third-party
||hotjar.com^$third-party
||cdn.taboola.com/libtrc/*/loader.js^$script,third-party
||widgets.outbrain.com/outbrain.js^$script,third-party
||static.criteo.net/js/ld/publishertag.js^$script,third-party
||ads.rubiconproject.com^$third-party
||adserver.adtech.de^$third-party
||ads.pubmatic.com^$third-party
||ads.stickyadstv.com^$third-party
||c.amazon-adsystem.com/aax2/apstag.js^$script,third-party
||js-sec.indexww.com/ht/p/$script,third-party
! Match the actual filename only. Bundlers may include other filenames in the query.
/^https?:\/\/[^/?#]+\/(?:[^?#]*\/)?(?:(?:adsbygoogle|prebid(?:-bundle)?)(?:\.min)?\.js|wp-content\/plugins\/(?:ad-inserter\/js\/ai\.min|adsanity\/js\/display)\.js)(?:[?#]|$)/$script
##.adsbygoogle
##.ad-banner
##.ad-slot
##.ad-unit
##.advertisement-slot
##.bloco-publicidade
##.sponsored:empty
##.ad-container:empty
##.ad-placeholder:empty
##.ad-wrapper:empty
##.publicidade:empty
##.advertising:empty
##[id^='div-gpt-ad-']
##[id^='google_ads_iframe_']
##[data-ad-client^='ca-pub-'][data-ad-slot]
##[data-ad-status='unfilled'][data-ad-slot]
";

// Only the committed origin is retained. Never cache request paths, queries,
// allow decisions or data shared between tabs. Use the engine's own PSL.
enum PageOrigin {
    Prepared(RequestUrl),
    Raw(String),
}

impl Default for PageOrigin {
    fn default() -> Self {
        Self::Raw(String::new())
    }
}

impl PageOrigin {
    fn new(origin: String) -> Self {
        match parse_url(&origin) {
            Some(parsed) if parsed.url == origin => Self::Prepared(parsed),
            _ => Self::Raw(origin),
        }
    }

    fn as_str(&self) -> &str {
        match self {
            Self::Prepared(source) => &source.url,
            Self::Raw(raw) => raw,
        }
    }

    fn request(&self, url: &str, kind: &str, method: &str) -> Option<Request> {
        let Self::Prepared(source) = self else {
            return Request::new(url, self.as_str(), kind, method).ok();
        };
        // Require the slash after the whole authority, including any port.
        // A prefix alone would confuse host.example with host.example.evil.
        // The engine appends everything past that slash verbatim, except
        // trailing C0/space. Only the authority can lose interior tabs or CR/LF.
        if url
            .strip_prefix(&source.url)
            .is_some_and(|path| path.starts_with('/'))
            && !url.ends_with(|c: char| c <= ' ')
        {
            return Some(Request::preparsed(
                url,
                source.hostname(),
                source.hostname(),
                kind,
                false,
                method,
            ));
        }
        let prefix = network_prefix(url);
        let target = parse_url(prefix)?;
        if target.url != prefix {
            return Request::new(url, &source.url, kind, method).ok();
        }
        Some(Request::preparsed(
            url,
            target.hostname(),
            source.hostname(),
            kind,
            target.domain() != source.domain(),
            method,
        ))
    }
}

// adblock 0.13.7 copies the entire input twice to resolve a host. For
// ordinary HTTP(S) targets it appends the path verbatim after trimming
// trailing C0/space. Keep the delimiter and let the engine parse the host,
// port and public suffix. Request::preparsed still sees the complete URL.
fn network_prefix(url: &str) -> &str {
    let Some((authority, path)) = url
        .strip_prefix("https://")
        .or_else(|| url.strip_prefix("http://"))
        .and_then(|rest| rest.split_once('/'))
    else {
        return url;
    };
    if authority.is_empty()
        || authority
            .bytes()
            .any(|b| matches!(b, b'\\' | b'@' | b'?' | b'#'))
        || url.ends_with(|c: char| c <= ' ')
    {
        return url;
    }
    &url[..url.len() - path.len()]
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[repr(i32)]
pub(crate) enum PrivateLevel {
    Strict = 0,
    #[default]
    Balanced = 1,
    Compatible = 2,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Policy {
    Normal,
    Strict,
    Balanced,
    Compatible,
}

#[derive(Debug, PartialEq)]
enum Decision {
    Allow,
    Block,
    Replace(&'static neutral::Content),
    Rewrite(String),
}

enum CosmeticPlan {
    SiteOnly(String),
    Scan(UrlSpecificResources),
}

pub struct Rules {
    engine: Engine,
    hosts: adblock::filters::atlas::HostIndex,
    lists: usize,
    source_hashes: Vec<compiled::Digest>,
}
impl std::fmt::Debug for Rules {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Rules")
            .field("lists", &self.lists)
            .finish_non_exhaustive()
    }
}
impl Rules {
    fn compile(lists: impl IntoIterator<Item = String>) -> Self {
        let mut count = 0;
        let mut set = FilterSet::new(false);
        set.add_filter_list(BUILTIN.to_owned(), ParseOptions::default());
        for text in lists {
            count += 1;
            // FilterSet retains every source while building the shared engine.
            let mut text = desktop_rules(text);
            text.shrink_to_fit();
            set.add_filter_list(text, ParseOptions::default());
        }
        let (mut engine, hosts) = Engine::with_host_index(set);
        neutral::install(&mut engine);
        Self {
            engine,
            hosts,
            lists: count,
            source_hashes: Vec::new(),
        }
    }

    fn decide(
        &self,
        url: &str,
        source: &str,
        kind: &str,
        method: &str,
        policy: Policy,
    ) -> Decision {
        self.filter(url, kind, method, policy, |target| {
            Request::new(target, source, kind, method).ok()
        })
    }

    fn filter(
        &self,
        url: &str,
        kind: &str,
        method: &str,
        policy: Policy,
        request: impl Fn(&str) -> Option<Request>,
    ) -> Decision {
        let private = policy != Policy::Normal;
        if private
            && (kind == "ping" || !(url.starts_with("https://") || url.starts_with("wss://")))
        {
            return Decision::Block;
        }
        // A removeparam rule can reveal a different, blocked URL. Check the
        // final target before handing any rewritten request to WebView2.
        let mut rewritten: Option<String> = None;
        for _ in 0..=4 {
            let target = rewritten.as_deref().unwrap_or(url);
            let Some(req) = request(target) else {
                return if private || rewritten.is_some() {
                    Decision::Block
                } else {
                    Decision::Allow
                };
            };
            match self.evaluate(&req, target, kind, method, policy) {
                Decision::Rewrite(next) => rewritten = Some(next),
                Decision::Allow => return rewritten.map_or(Decision::Allow, Decision::Rewrite),
                other => return other,
            }
        }
        Decision::Block
    }

    fn evaluate(
        &self,
        req: &Request,
        url: &str,
        kind: &str,
        method: &str,
        policy: Policy,
    ) -> Decision {
        if kind != "document"
            && req.is_third_party
            && (policy == Policy::Strict
                || (policy == Policy::Balanced
                    && !(kind == "image"
                        && matches!(method, "GET" | "HEAD")
                        && url.starts_with("https://"))))
        {
            return Decision::Block;
        }
        // A host hit only supplies an ordinary match. The same engine still
        // applies exceptions, important rules, redirects and parameter rules.
        let result = self
            .engine
            .check_network_request_subset(req, self.hosts.matches(req), false);
        if result.should_block() {
            if method == "GET"
                && kind != "document"
                && let Some(data) = result.redirect
                && let Some(reply) = neutral::lookup(&data)
            {
                return Decision::Replace(reply);
            }
            return Decision::Block;
        }
        // Only permit query parameter removal on a read-only request.
        if matches!(method, "GET" | "HEAD")
            && let Some(next) = result.rewritten_url
            && let (Ok(mut old), Ok(mut new)) = (Url::parse(url), Url::parse(&next))
        {
            old.set_query(None);
            new.set_query(None);
            if old == new && next.len() < url.len() {
                return Decision::Rewrite(next);
            }
        }
        Decision::Allow
    }

    fn reader_url(&self, input: &Url) -> Option<Url> {
        let mut url = input.clone();
        // Fragments are local. Match exactly what WinHTTP will send and
        // recheck the request after each query-parameter removal.
        url.set_fragment(None);
        match self.decide(
            url.as_str(),
            url.as_str(),
            "document",
            "GET",
            Policy::Normal,
        ) {
            Decision::Allow => {}
            Decision::Rewrite(next) => url = Url::parse(&next).ok()?,
            Decision::Block | Decision::Replace(_) => return None,
        }
        url.set_fragment(input.fragment());
        Some(url)
    }

    fn cosmetic_plan(&self, url: &str) -> CosmeticPlan {
        let resources = self.engine.url_cosmetic_resources(url);
        if resources.generichide {
            CosmeticPlan::SiteOnly(self.styles(resources, &[], &[], false))
        } else {
            CosmeticPlan::Scan(resources)
        }
    }

    fn cosmetic(&self, url: &str, classes: &[&str], ids: &[&str], late: bool) -> String {
        self.styles(self.engine.url_cosmetic_resources(url), classes, ids, late)
    }

    fn styles(
        &self,
        mut resources: UrlSpecificResources,
        classes: &[&str],
        ids: &[&str],
        late: bool,
    ) -> String {
        if late {
            // Site-specific CSS already applies to future elements. Only
            // class/id lookups can find additional generic filters.
            resources.hide_selectors.clear();
        }
        if !resources.generichide {
            resources
                .hide_selectors
                .extend(
                    self.engine
                        .hidden_class_id_selectors(classes, ids, &resources.exceptions),
                );
        }
        let mut css = String::new();
        for selector in resources.hide_selectors {
            if css.len() > 128 * 1024 {
                break;
            }
            if safe_selector(&selector) {
                css.push_str(&selector);
                css.push_str("{display:none!important}\n");
            }
        }
        css
    }
}

// Unknown expressions enable neither branch, even under negation.
fn desktop_condition(expression: &str) -> Option<bool> {
    let (name, negated) = match expression.strip_prefix('!') {
        Some(name) => (name.trim_start(), true),
        None => (expression, false),
    };
    match name {
        "env_chromium" | "true" => Some(!negated),
        "env_safari" | "env_firefox" | "env_mobile" | "env_mv3" | "ext_ubol" | "ext_devbuild"
        | "cap_html_filtering" | "cap_ipaddress" | "false" => Some(negated),
        _ => None,
    }
}

struct Branch {
    parent: bool,
    alternative: bool,
}

fn directive(line: &str, active: bool, stack: &mut Vec<Branch>) -> bool {
    let line = line.trim_end();
    let (keyword, rest) = line.split_once(char::is_whitespace).unwrap_or((line, ""));
    match keyword {
        "!#if" => {
            let condition = desktop_condition(rest.trim_start());
            stack.push(Branch {
                parent: active,
                alternative: active && condition == Some(false),
            });
            active && condition == Some(true)
        }
        "!#else" if rest.is_empty() => stack
            .last_mut()
            .map_or(active, |branch| std::mem::take(&mut branch.alternative)),
        "!#endif" if rest.is_empty() => stack.pop().map_or(active, |branch| branch.parent),
        _ => active,
    }
}

// EasyList's /prebid.$script,domain=~prebid.org also matches query values
// and source maps. Scope only that signature to script filenames. Keep the
// engine in charge of domain exclusions, exceptions and independent blocks.
const PREBID_PATH: &str = r"/^https?:\/\/[^/?#]+\/(?:[^?#]*\/)?prebid\.(?:[^/?#]+\.)?[cm]?js(?:[?#]|$)/$script,domain=~prebid.org";

#[derive(Default)]
struct PrebidRule {
    block: bool,
    cancel: bool,
}

impl PrebidRule {
    fn take(&mut self, options: &[u8]) -> bool {
        let (mut script, mut domain, mut cancel) = (false, false, false);
        for option in options.split(|&b| b == b',') {
            match option {
                b"script" => script = true,
                b"domain=~prebid.org" => domain = true,
                b"badfilter" => cancel = true,
                _ => return false,
            }
        }
        if !(script && domain) {
            return false;
        }
        self.block |= !cancel;
        self.cancel |= cancel;
        true
    }
}

fn desktop_rules(text: String) -> String {
    // Compact into the allocation owned by the loader. Both cursors move
    // forward. Append any longer replacement only after reading all lines.
    let mut data = text.into_bytes();
    let mut prebid = PrebidRule::default();
    let mut read = if data.starts_with(b"\xef\xbb\xbf") {
        3
    } else {
        0
    };
    let mut written = 0;
    let mut stack = Vec::new();
    let mut active = true;
    let size = data.len();
    while read < size {
        let start = read;
        let mut end = start;
        let mut hash = None;
        while end < size {
            match data[end] {
                b'\n' => break,
                b'#' if hash.is_none() => hash = Some(end - start),
                _ => {}
            }
            end += 1;
        }
        let terminated = end < data.len();
        read = end + usize::from(terminated);
        let end = end - usize::from(terminated && end > start && data[end - 1] == b'\r');
        let line = &data[start..end];
        if line.starts_with(b"!#") {
            // The input was a String and CR/LF cannot split a UTF-8 scalar.
            active = directive(
                std::str::from_utf8(line).expect("UTF-8 directive"),
                active,
                &mut stack,
            );
            continue;
        }
        if active {
            // adblock 0.13 reads the first 1024 bytes for list metadata.
            // Only remove comments and blank lines beyond that prefix.
            if written >= 1024 && (line.is_empty() || line.starts_with(b"!")) {
                continue;
            }
            if let Some(options) = line.strip_prefix(b"/prebid.$")
                && prebid.take(options)
            {
                continue;
            }
            // Vectra never executes subscription scriptlets. Reject only the
            // injection form, never exceptions or network patterns with '#'.
            if let Some(pos) = hash
                && line[pos..].starts_with(b"##+js(")
                && line[..pos]
                    .iter()
                    .copied()
                    .all(|b| b.is_ascii_alphanumeric() || b".-_,~*".contains(&b))
            {
                continue;
            }
            if written != start {
                data.copy_within(start..end, written);
            }
            written += end - start;
            if written == data.len() {
                data.push(b'\n');
            } else {
                data[written] = b'\n';
            }
            written += 1;
        }
    }
    data.truncate(written);
    // $badfilter can come from a different list. Give both forms the same
    // new pattern so the engine still pairs them regardless of list order.
    if prebid.block || prebid.cancel {
        data.extend_from_slice(PREBID_PATH.as_bytes());
        if prebid.cancel {
            data.extend_from_slice(b",badfilter");
        }
        data.push(b'\n');
    }
    String::from_utf8(data).expect("joined UTF-8 lines")
}

fn safe_selector(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 2048
        && !s.contains(['{', '}', '@', ';', '\0', '<'])
        && !s.contains("/*")
        && !s.match_indices('(').any(|(at, _)| {
            s.as_bytes()[..at]
                .last_chunk::<3>()
                .is_some_and(|word| word.eq_ignore_ascii_case(b"url"))
        })
}

#[cfg(feature = "dev-mcp")]
pub fn prepare(dir: &Path) -> crate::Result<()> {
    let report = catalog::refresh(dir, true)?;
    let start = std::time::Instant::now();
    let rules = Rules::compile(catalog::cached(dir));
    println!(
        "{report:?}, {}/{} listas, {:?} para compilar",
        rules.lists,
        catalog::LISTS.len(),
        start.elapsed()
    );
    if rules.lists != catalog::LISTS.len() || report.failed != 0 {
        return Err("Atualização incompleta".into());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use Policy::{Compatible, Normal, Strict};

    #[test]
    fn local_ad_scripts_and_dedicated_ad_services_work_without_subscriptions() {
        let rules = Rules::compile(vec![
            "@@||journal.example/assets/prebid-bundle.min.js$script,domain=editor.example".into(),
        ]);
        for path in [
            "assets/prebid-bundle.js",
            "assets/prebid-bundle.min.js?v=3",
            "js/prebid.min.js?v=3",
            "js/prebid.js",
            "js/adsbygoogle.js",
            "js/adsbygoogle.min.js",
            "wp-content/plugins/ad-inserter/js/ai.min.js",
            "wp-content/plugins/adsanity/js/display.js",
        ] {
            let url = format!("https://journal.example/{path}");
            assert_eq!(
                rules.decide(&url, "https://journal.example", "script", "GET", Normal),
                Decision::Block,
                "{path}"
            );
            assert_eq!(
                rules.decide(&url, "https://journal.example", "document", "GET", Normal),
                Decision::Allow
            );
        }
        for url in [
            "https://cdn.taboola.com/libtrc/publisher/loader.js",
            "https://widgets.outbrain.com/outbrain.js",
            "https://static.criteo.net/js/ld/publishertag.js",
            "https://securepubads.g.doubleclick.net/tag/js/gpt.js",
            "https://c.amazon-adsystem.com/aax2/apstag.js",
            "https://js-sec.indexww.com/ht/p/1234-5678.js",
            "https://pagead2.googlesyndication.com/pagead/js/adsbygoogle.js",
            "https://cdn.jsdelivr.net/npm/prebid.js@9/dist/prebid.js",
        ] {
            assert_eq!(
                rules.decide(url, "https://journal.example", "script", "GET", Normal),
                Decision::Block,
                "{url}"
            );
        }
        for url in [
            "https://journal.example/assets/prebid-bundle.min.js",
            "https://journal.example/adsbygoogle.js.map",
            "https://journal.example/combine.js?files=/core.js,/adsbygoogle.js,/checkout.js",
            "https://journal.example/assets/prebid-bundle.js/utils.js",
            "https://journal.example/docs/prebid-bundle.json",
            "https://journal.example/js/display.js",
            "https://taboola.com.example/content.js",
            "https://widgets.outbrain.com/app.js",
            "https://journal.example/assets/ai.min.js",
            "https://journal.example/prebid.js.map",
            "https://journal.example/not-prebid.js",
            "https://journal.example/checkout.js?include=/prebid.min.js",
            "https://c.amazon-adsystem.com/aax2/checkout.js",
            "https://js-sec.indexww.com/content/app.js",
            "https://journal.example/assets/ads.js",
        ] {
            assert_eq!(
                rules.decide(url, "https://editor.example", "script", "GET", Normal),
                Decision::Allow,
                "{url}"
            );
        }
    }

    #[test]
    fn prebid_subscription_matches_script_paths_and_keeps_its_scope() {
        let rules = Rules::compile(["/prebid.$script,domain=~prebid.org\r\n".into()]);
        let source = "https://news.example";
        let decide = |url, origin, kind| rules.decide(url, origin, kind, "GET", Normal);
        for url in [
            "https://news.example/assets/prebid.js.map",
            "https://static.example/prebid.min.js.map?hash=123",
            "https://news.example/cart.js?include=/prebid.min.js",
            "https://static.example/app.js?v=1&ref=/cdn/prebid.8.2.js",
            "https://news.example/app.js#/prebid.js",
            "https://static.example/prebid.js/docs.js",
        ] {
            assert_eq!(decide(url, source, "script"), Decision::Allow, "{url}");
        }
        for url in [
            "https://static.example/prebid.js?ref=/app.js",
            "https://news.example/prebid-bundle.min.js",
            "https://static.example/bids/PREBID.9.1.MIN.JS?v=3",
            "http://static.example/prebid.vendor.mjs?file=/prebid.js.map",
            "https://news.example/libs/prebid.cjs",
        ] {
            assert_eq!(decide(url, source, "script"), Decision::Block, "{url}");
        }
        let versioned = "https://static.example/prebid.8.2.js";
        assert_eq!(decide(versioned, source, "image"), Decision::Allow);
        assert_eq!(
            decide(versioned, "https://docs.prebid.org", "script"),
            Decision::Allow
        );
    }

    #[test]
    fn prebid_precision_keeps_independent_filters_and_exceptions() {
        let rules = Rules::compile([
            "/prebid.$script,domain=~prebid.org".into(),
            "||blocked.example^$script\n\
             &tracking=1$script\n\
             @@||cdn.example/prebid.vendor.js$script\n\
             @@||cdn.example/prebid.js.map$script\n\
             ||cdn.example/prebid.js.map$script,important\n\
             /prebid.$script,domain=protected.example"
                .into(),
        ]);
        let decide = |url, source| rules.decide(url, source, "script", "GET", Normal);
        let source = "https://news.example";
        assert_eq!(
            decide("https://cdn.example/prebid.vendor.js", source),
            Decision::Allow
        );
        for url in [
            "https://blocked.example/prebid.js.map",
            "https://cdn.example/app.js?src=/prebid.min.js&tracking=1",
            "https://cdn.example/prebid.js.map",
        ] {
            assert_eq!(decide(url, source), Decision::Block, "{url}");
        }
        let query = "https://cdn.example/app.js?src=/prebid.min.js";
        assert_eq!(decide(query, source), Decision::Allow);
        assert_eq!(decide(query, "https://protected.example"), Decision::Block);
    }

    #[test]
    fn prebid_badfilter_and_inactive_rules_do_not_enable_a_block() {
        let url = "https://cdn.example/prebid.vendor.mjs";
        let rule = "/prebid.$script,domain=~prebid.org";
        for lists in [
            vec![format!("!#if env_mobile\n{rule}\n!#endif")],
            vec![
                rule.into(),
                "/prebid.$badfilter,domain=~prebid.org,script".into(),
            ],
        ] {
            let rules = Rules::compile(lists);
            assert_eq!(
                rules.decide(url, "https://news.example", "script", "GET", Normal),
                Decision::Allow
            );
        }
    }

    #[test]
    fn skip_only_script_injections_in_the_prepared_text() {
        let keep = "! Title: test\n||example.test/path##+js(x)$script\n@@||a.test^\nsite.test##.banner\nsite.test#@#.banner\n";
        let input = format!("{keep}site.test,~ok.site.test##+js(set, ad, false)\n");
        assert_eq!(desktop_rules(input), keep);
    }

    #[test]
    fn host_lookup_omits_only_the_path_of_ordinary_network_targets() {
        let url = format!("https://cdn.site.co.uk:8443/img?key={}", "x".repeat(8192));
        assert_eq!(network_prefix(&url), "https://cdn.site.co.uk:8443/");
        assert_eq!(network_prefix("http://[::1]:81/ação"), "http://[::1]:81/");
        for unusual in [
            "https:///site.example/ad.js",
            "https://site.example\\other/ad.js",
            "https://user@site.example/ad.js",
            "https://site.example?next=/ad.js",
            "https://site.example/ad.js\u{000c}",
            "wss://site.example/chat",
        ] {
            assert_eq!(network_prefix(unusual), unusual);
        }
    }

    #[test]
    fn prepared_sources_match_canonical_requests_and_private_boundaries() {
        let rules = Rules::compile(vec![
            "||cdn.site.co.uk^$script,domain=news.site.co.uk\n@@||cdn.site.co.uk/library.js$script\n||site.co.uk^$removeparam=click\n||ads.example^$third-party".into()
        ]);
        for origin in [
            "https://news.site.co.uk",
            "https://portal.example:8443",
            "https://127.0.0.1:1234",
            "https://[::1]",
            "https://xn--bcher-kva.example",
            "",
        ] {
            let site = PageOrigin::new(origin.to_owned());
            for target in [
                format!("{origin}/news/%C3%A7?click=yes&keep=2"),
                format!("{origin}/js/á\r\nfile.js?q=a\tb"),
                format!("{origin}/asset.js?q={}", "x".repeat(8192)),
                format!("{origin}/asset.js\u{000c}"),
                format!("{origin}.example.com/a.js"),
                format!("{origin}@ads.example/a.js"),
                "https://cdn.site.co.uk/library.js".into(),
                "https://cdn.site.co.uk/ad.js".into(),
                "https://cdn.site.co.uk:8443/ad.js?click=yes&keep=2#part".into(),
                "https://cdn.site.co.uk/ad.js\u{000c}".into(),
                "https://[::1]:81/ação?q=https://ads.example/".into(),
                "https:///ads.example/ad.js".into(),
                "https://site.example\\ads.example/ad.js".into(),
                "https://site.example?next=/ad.js".into(),
                format!("https://cdn.site.co.uk/lib.js?click={}", "x".repeat(8192)),
                "https://ADS.example/ad.js".into(),
                "https://bücher.example/test.js".into(),
                "wss://news.site.co.uk/chat".into(),
                "invalid".into(),
                "http://other.example/".into(),
            ] {
                for (kind, method) in [
                    ("script", "GET"),
                    ("image", "HEAD"),
                    ("xmlhttprequest", "POST"),
                ] {
                    let direct = Request::new(&target, origin, kind, method).ok();
                    let cached = site.request(&target, kind, method);
                    assert_eq!(direct.is_some(), cached.is_some());
                    if let (Some(a), Some(b)) = (direct, cached) {
                        assert_eq!(a.url, b.url);
                        assert_eq!(a.hostname, b.hostname);
                        assert_eq!(a.hostname_hashes, b.hostname_hashes);
                        assert_eq!(a.method, b.method);
                        assert_eq!(a.source_hostname_hashes, b.source_hostname_hashes);
                        assert_eq!(a.is_third_party, b.is_third_party);
                        assert_eq!(a.request_type, b.request_type);
                        assert_eq!(a.get_tokens(), b.get_tokens());
                    }
                    for policy in [Strict, Policy::Balanced, Compatible, Normal] {
                        assert_eq!(
                            rules.filter(&target, kind, method, policy, |u| site
                                .request(u, kind, method)),
                            rules.decide(&target, origin, kind, method, policy),
                            "{origin} {target}"
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn query_cleanup_cannot_bypass_a_final_network_block() {
        let rules = Rules::compile(vec![
            "|https://cdn.example/asset.js|$script\n||cdn.example^$script,removeparam=tracking"
                .into(),
        ]);
        let url = "https://cdn.example/asset.js?tracking=1";
        assert_eq!(
            rules.decide(url, "https://site.example", "script", "GET", Normal),
            Decision::Block
        );
        assert_eq!(
            rules.decide(url, "https://site.example", "script", "POST", Normal),
            Decision::Allow
        );
    }

    #[test]
    fn reader_filters_the_network_target_on_every_rewrite_and_keeps_local_anchors() {
        let rules = Rules::compile(vec![
            "|https://example.org/blocked|$document\n||example.org^$removeparam=tracking".into(),
        ]);
        let resolve = |s: &str| rules.reader_url(&Url::parse(s).unwrap());
        assert!(resolve("https://example.org/blocked").is_none());
        assert!(resolve("https://example.org/blocked#section").is_none());
        assert!(resolve("https://example.org/blocked?tracking=1#section").is_none());
        assert_eq!(
            resolve("https://example.org/ok?tracking=1&k=2#section")
                .unwrap()
                .as_str(),
            "https://example.org/ok?k=2#section"
        );
    }
    use windows::Win32::Networking::WinHttp::*;
    #[test]
    fn list_rejects_html_truncation_binary_and_bad_directives() {
        let list = &catalog::LISTS[0];
        let data = format!(
            "! Title: EasyList\n{}",
            "||ad.doubleclick.net^\n".repeat(50000)
        );
        assert!(list.valid(&data));
        for bad in [
            "",
            "! Title: EasyList\n||x.test^",
            "<html>! Title: EasyList</html>",
            "\0",
        ] {
            assert!(!list.valid(bad));
        }
        assert!(!list.valid(&data.replace("! Title: EasyList", "<html>")));
        assert!(!list.valid(&format!("{data}{}", "a".repeat(32769))));
    }
    #[test]
    fn implicit_redirects_and_credentials_disabled() {
        assert_eq!(
            https::DENY & WINHTTP_DISABLE_REDIRECTS,
            WINHTTP_DISABLE_REDIRECTS
        );
        assert_ne!(https::DENY & WINHTTP_DISABLE_AUTHENTICATION, 0);
        assert_ne!(https::DENY & WINHTTP_DISABLE_COOKIES, 0);
        assert!(https::valid_tag("W/\"a-b-31\""));
        assert!(!https::valid_tag("\"value\"\r\nCookie: x"));
    }
    #[test]
    fn adblock_handles_type_party_exception_and_tracking() {
        let rules = Rules::compile(vec![
            "||ads.example^$script,third-party\n\
             @@||ads.example/ok.js$script,domain=site.test\n\
             ||pixel.example^$image\n\
             ||test.invalid^$removeparam=tracking\n\
             "
            .into(),
        ]);
        let decide = |url, from, kind| rules.decide(url, from, kind, "GET", Normal);
        assert_eq!(
            decide("https://ads.example/a.js", "https://site.test", "script"),
            Decision::Block
        );
        assert_eq!(
            decide("https://ads.example/a.js", "https://ads.example", "script"),
            Decision::Allow
        );
        assert_eq!(
            decide("https://ads.example/ok.js", "https://site.test", "script"),
            Decision::Allow
        );
        assert_eq!(
            decide("https://pixel.example/a", "https://site.test", "image"),
            Decision::Block
        );
        assert_eq!(
            decide("https://pixel.example/a", "https://site.test", "script"),
            Decision::Allow
        );
        assert_eq!(
            decide(
                "https://test.invalid/p?x=1&tracking=abc",
                "https://site.test",
                "xmlhttprequest"
            ),
            Decision::Rewrite("https://test.invalid/p?x=1".into())
        );
    }
    #[test]
    fn inert_replacements_respect_exceptions_and_never_replace_main_documents() {
        let rules = Rules::compile(vec![
            "||ad.example^$script,redirect=noopjs\n\
             @@||ad.example/player.js$script\n\
             ||ad.example/pixel$redirect=1x1.gif\n\
             ||ad.example/bad$redirect=remote-resource\n\
             ||ad.example/doc$document,redirect=noopframe"
                .into(),
        ]);
        let action = |path: &str, kind| {
            rules.decide(
                &format!("https://ad.example/{path}"),
                "https://site.test/",
                kind,
                "GET",
                Normal,
            )
        };
        assert!(
            matches!(action("tracker.js","script"),Decision::Replace(r) if r.mime=="application/javascript" && r.body.is_empty())
        );
        assert_eq!(action("player.js", "script"), Decision::Allow);
        assert!(
            matches!(action("pixel","image"),Decision::Replace(r) if r.body.starts_with(b"GIF89a"))
        );
        assert_eq!(action("bad", "image"), Decision::Block);
        assert!(!matches!(action("doc", "document"), Decision::Replace(_)));
    }
    #[test]
    fn balanced_external_images_still_go_through_the_filters() {
        let rules = Rules::compile(vec!["||tracker.test^$third-party".into()]);
        let action = |url, kind, method| {
            rules.decide(url, "https://example.org", kind, method, Policy::Balanced)
        };
        for method in ["GET", "HEAD"] {
            assert_eq!(
                action("https://cdn.test/photo.png", "image", method),
                Decision::Allow
            );
        }
        for (url, kind, method) in [
            ("https://tracker.test/pixel", "image", "GET"),
            ("http://cdn.test/photo.png", "image", "GET"),
            ("https://cdn.test/photo.png", "image", "POST"),
            ("https://cdn.test/file.png", "script", "GET"),
            ("https://cdn.test/frame", "subdocument", "GET"),
            ("https://cdn.test/login", "xmlhttprequest", "GET"),
        ] {
            assert_eq!(action(url, kind, method), Decision::Block, "{url}");
        }
    }

    #[test]
    fn private_compatible_allows_cdn_and_auth_requests_but_keeps_private_guards() {
        let rules = Rules::compile(vec!["||tracker.test^$third-party".into()]);
        let action =
            |url, kind, method| rules.decide(url, "https://example.org", kind, method, Compatible);
        for (url, kind, method) in [
            ("https://cdn.test/photo.png", "image", "GET"),
            ("https://auth.test/widget", "subdocument", "GET"),
            ("https://auth.test/logout", "xmlhttprequest", "POST"),
        ] {
            assert_eq!(action(url, kind, method), Decision::Allow, "{url}");
        }
        for (url, kind) in [
            ("https://tracker.test/pixel", "image"),
            ("https://example.org/beacon", "ping"),
            ("http://cdn.test/photo.png", "image"),
            ("ws://auth.test/socket", "websocket"),
        ] {
            assert_eq!(action(url, kind, "GET"), Decision::Block, "{url}");
        }
    }

    #[test]
    fn private_blocks_cross_site_beacons_and_insecure_subresources() {
        let rules = Rules::compile(vec![]);
        for (url, kind) in [
            ("https://track.example/b", "ping"),
            ("http://example.org/", "image"),
            ("https://third.test/foo", "script"),
        ] {
            assert_eq!(
                rules.decide(url, "https://example.org", kind, "GET", Strict),
                Decision::Block
            );
        }
        assert_eq!(
            rules.decide(
                "https://static.example.org/app.js",
                "https://www.example.org",
                "script",
                "GET",
                Strict
            ),
            Decision::Allow
        );
        assert_eq!(
            rules.decide(
                "https://other.example/",
                "https://example.org",
                "document",
                "GET",
                Strict
            ),
            Decision::Allow
        );
    }
    #[test]
    fn filter_preprocessing_reuses_the_source_for_normalized_lists() {
        let text =
            String::from("! Lista\r\n!#if true\r\n||tracker.test^\r\n!#endif\nsite.test##.banner");
        let ptr = text.as_ptr();
        let rules = desktop_rules(text);
        assert_eq!(rules, "! Lista\n||tracker.test^\nsite.test##.banner\n");
        assert_eq!(rules.as_ptr(), ptr);
        for (input, expected) in [
            ("", ""),
            ("\n", "\n"),
            ("â日\r", "â日\r\n"),
            ("ã\r\n\r\n", "ã\n\n"),
        ] {
            assert_eq!(desktop_rules(input.to_owned()), expected);
        }
    }
    #[test]
    fn compact_lists_retain_the_header_rules_exceptions_and_directives() {
        let header = format!("! Title: Lista\n! {}\n", "a".repeat(1024));
        let rules = "||tracker.test^\n@@||tracker.test/ok$script\nsite.test##.ads\n";
        let list = format!(
            "{header}! comentário\n\n!#if env_chromium\n{rules}!#else\n||wrong.test^\n!#endif\n"
        );
        assert_eq!(desktop_rules(list), format!("{header}{rules}"));
        let plain = format!("{header}! comentário\n\n{rules}");
        assert_eq!(desktop_rules(plain), format!("{header}{rules}"));
    }

    #[test]
    fn conditional_whitespace_and_orphan_markers_do_not_hide_the_rest_of_a_list() {
        for sep in [" ", "\t", " \t"] {
            let rules = format!("!#if{sep}env_mobile\r\nmobile\n!#else\ndesktop\n!#endif\nend\n");
            assert_eq!(desktop_rules(rules), "desktop\nend\n");
        }
        assert_eq!(desktop_rules("!#endif\nA\n!#else\nB".into()), "A\nB\n");
        assert_eq!(
            desktop_rules("!#if\nA\n!#else\nB\n!#endif\nC".into()),
            "C\n"
        );
        assert_eq!(
            desktop_rules("\u{feff}!#if false\nA\n!#else\nB\n!#else\nC\n!#endif\nD".into()),
            "B\nD\n"
        );
    }
    #[test]
    fn desktop_does_not_combine_incompatible_preprocessor_branches() {
        let text = "!#if env_chromium\nA\n!#if !env_mobile\nB\n!#else\nC\n!#endif\n!#endif\n!#if new_condition\nD\n!#else\nE\n!#endif\n!#include /ads.txt\nF\n";
        assert_eq!(desktop_rules(text.to_owned()), "A\nB\nF\n");
    }
    #[test]
    fn generic_class_works_with_loopback_and_site_exception() {
        let rules = Rules::compile(vec!["site.test#@#.adsbygoogle".to_owned()]);
        assert!(
            rules
                .cosmetic("http://127.0.0.1:1234/", &["adsbygoogle"], &[], false)
                .contains(".adsbygoogle{")
        );
        assert!(
            !rules
                .cosmetic("https://site.test/", &["adsbygoogle"], &[], false)
                .contains(".adsbygoogle{")
        );
    }
    #[test]
    fn generic_exceptions_keep_site_rules_and_other_hosts_independent() {
        let rules = Rules::compile(vec![
            "@@://127.0.0.1$generichide\n127.0.0.1##.sponsor".into(),
        ]);
        let CosmeticPlan::SiteOnly(direct) = rules.cosmetic_plan("http://127.0.0.1:8080/") else {
            panic!("generic exception must avoid scanning the document");
        };
        assert!(direct.contains(".sponsor") && !direct.contains("adsbygoogle"));
        assert!(matches!(
            rules.cosmetic_plan("http://127.0.0.2:8080/"),
            CosmeticPlan::Scan(_)
        ));
        let empty = Rules::compile(vec!["@@||empty.test^$generichide".into()]);
        assert!(
            matches!(empty.cosmetic_plan("https://empty.test/"), CosmeticPlan::SiteOnly(css) if css.is_empty())
        );
        let css = rules.cosmetic("http://127.0.0.1:8080/", &["adsbygoogle"], &[], false);
        assert!(!css.contains("adsbygoogle"));
        assert!(css.contains(".sponsor"));
        assert!(
            rules
                .cosmetic("http://127.0.0.2:8080/", &["adsbygoogle"], &[], false)
                .contains(".adsbygoogle")
        );
    }
    #[test]
    fn unfilled_ad_slots_respect_exceptions_without_subscriptions() {
        let selector = "[data-ad-status='unfilled'][data-ad-slot]";
        let rules = Rules::compile(vec![format!("publisher.test#@#{selector}")]);
        // The CSS parser serializes attribute values with canonical quotes.
        let has_rule = |url| {
            let css = rules.cosmetic(url, &[], &[], false).replace('"', "'");
            css.lines().any(|line| line.starts_with(selector))
        };
        assert!(has_rule("https://news.test/"));
        assert!(!has_rule("https://publisher.test/"));
    }
    #[test]
    fn empty_sponsor_placeholders_respect_site_exceptions() {
        let rules = Rules::compile(vec!["publisher.test#@#.sponsored:empty".into()]);
        let slots = ["sponsored", "ad-container", "ad-unit", "ad-slot"];
        let css = rules.cosmetic("https://news.test/", &slots, &[], false);
        for selector in [
            ".sponsored:empty{",
            ".ad-container:empty{",
            ".ad-unit{",
            ".ad-slot{",
        ] {
            assert!(css.contains(selector), "{selector} missing from {css}");
        }
        assert!(!css.contains(".sponsored{"));
        assert!(
            !rules
                .cosmetic("https://publisher.test/", &slots, &[], false)
                .contains(".sponsored:empty{")
        );
    }
    #[test]
    fn late_pass_honors_exceptions_and_only_adds_generic_rules() {
        let rules = Rules::compile(vec![
            "site.test##.sponsor\nsite.test#@#.ad-unit\n##.promo-box".into(),
        ]);
        let css = rules.cosmetic("https://site.test/", &["ad-unit", "promo-box"], &[], true);
        assert!(css.contains(".promo-box{"));
        assert!(!css.contains(".ad-unit") && !css.contains(".sponsor"));
    }
    #[test]
    fn cosmetics_do_not_evaluate_remote_code() {
        let rules = Rules::compile(vec![
            "site.example##.sponsor\n\
             site.example##+js(alert, test)\n\
             ##.banner_ad\n\
             site.example#@#.banner_ad\n\
             "
            .into(),
        ]);
        let css = rules.cosmetic("https://site.example/", &["banner_ad"], &[], false);
        assert!(css.contains(".sponsor"));
        assert!(!css.contains("alert") && !css.contains("banner_ad"));
        assert!(!safe_selector(
            ".a{}body{background:url(https://other.test)}"
        ));
        assert!(!safe_selector("é[title='UrL(x)']"));
        assert!(!safe_selector(".x:not(.y)uRL("));
        assert!(safe_selector("é:not(.url)"));
    }
}
