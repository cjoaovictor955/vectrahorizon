use super::*;

fn completion(r: &Reader, result: Result<Reply, &'static str>) -> Completion {
    Completion {
        tab: 1,
        cancel: r.pending.as_ref().unwrap().cancel.clone(),
        result,
    }
}

#[test]
fn addresses_never_fall_back_to_search_or_credentials() {
    for text in [
        "café",
        "a.com b",
        "http://example.org",
        "https://user@example.org",
        "javascript:example.org",
        "https://localhost",
        "//example.org",
        "file:///a.com",
        "example.org:444/file",
    ] {
        assert!(address(text).is_err(), "{text}");
    }
    assert_eq!(
        address("example.org/ação").unwrap().as_str(),
        "https://example.org/a%C3%A7%C3%A3o"
    );
}

#[test]
fn stale_clicks_cannot_match_a_new_reader_in_the_same_tab() {
    let url = address("example.org/article").unwrap();
    let mut reader = Reader::default();
    reader.navigate(url.clone());
    let previous = reader.generation;
    drop(reader);
    let mut replacement = Reader::default();
    replacement.navigate(url);
    assert_ne!(replacement.generation, previous);
}

#[test]
fn late_reply_cannot_replace_a_new_request_even_for_the_same_url() {
    let mut r = Reader::default();
    let url = address("example.org").unwrap();
    r.navigate(url.clone());
    let old = completion(&r, Err(BLOCKED));
    r.navigate(url);
    assert!(old.cancel.load(Ordering::Relaxed));
    r.accept(old);
    assert!(r.loading() && r.error.is_none());
    let fresh = completion(&r, Ok(Reply::Document(Document::notice("Ok", "Texto"))));
    r.accept(fresh);
    assert_eq!(r.page.unwrap().doc.title, "Ok");
}

#[test]
fn automatic_redirects_do_not_follow_a_login_or_a_different_hostname() {
    let initial = Url::parse("https://example.org/blog/start").unwrap();
    for (link, automatic, follows) in [
        ("https://example.org/blog/end", true, true),
        ("https://example.org/blog/end?state=x", true, false),
        ("https://example.org/login", true, false),
        ("https://www.example.org/blog/end", true, false),
        ("https://www.example.org/blog/end", false, true),
    ] {
        let mut reader = Reader {
            automatic,
            ..Default::default()
        };
        reader.navigate(initial.clone());
        let next = Url::parse(link).unwrap();
        reader.accept(completion(&reader, Ok(Reply::Redirect(next.clone()))));
        assert_eq!(reader.loading(), follows, "{link}");
        assert_eq!(reader.error.is_none(), follows, "{link}");
        assert_eq!(reader.url(), Some(if follows { &next } else { &initial }));
    }
}

#[test]
fn recheck_each_redirect_reject_other_hosts_and_bound_hops() {
    let start = address("www.example.org").unwrap();
    for forbidden in [
        "other.org",
        "cdn.example.org",
        "example.org.other.org",
        "www.www.example.org",
    ] {
        let mut r = Reader::default();
        r.navigate(start.clone());
        r.accept(completion(
            &r,
            Ok(Reply::Redirect(address(forbidden).unwrap())),
        ));
        assert_eq!(r.url(), Some(&start));
        assert!(r.error.is_some() && !r.loading());
    }
    let mut r = Reader::default();
    r.navigate(start);
    for hop in 0..MAX_HOPS {
        let url = address(&format!("example.org/{hop}")).unwrap();
        r.pending.as_mut().unwrap().dispatched = true;
        r.accept(completion(&r, Ok(Reply::Redirect(url.clone()))));
        assert_eq!(r.url(), Some(&url));
        assert!(!r.pending.as_ref().unwrap().dispatched);
    }
    r.accept(completion(
        &r,
        Ok(Reply::Redirect(address("example.org/end").unwrap())),
    ));
    assert!(r.error.is_some() && !r.loading());
}

#[test]
fn anchor_navigation_is_local_restores_scroll_and_invalidates_old_clicks() {
    let url = address("example.org/article").unwrap();
    let doc = document::html(
        &url,
        "<p>Um</p><h2 id='ação'>Dois</h2>",
        &AtomicBool::new(false),
    )
    .unwrap();
    let mut r = Reader::default();
    r.navigate(url.clone());
    r.display(doc);
    let page = r.page.clone().unwrap();
    page.scroll.set(43);
    let first = r.generation;
    r.navigate(url.join("#a%C3%A7%C3%A3o").unwrap());
    assert_ne!(first, r.generation);
    assert_eq!(page.jump.take(), Some(1));
    assert!(!r.loading());
    page.scroll.set(900);
    r.go(-1);
    assert_eq!(page.scroll.get(), 43);
    r.go(1);
    assert_eq!(page.scroll.get(), 900);
    assert!(Rc::ptr_eq(&page, r.page.as_ref().unwrap()));
}

#[test]
fn background_links_share_only_immutable_content_of_the_same_document() {
    let mut r = Reader::default();
    r.navigate(address("example.org/article").unwrap());
    r.display(Document::notice("Exemplo", "Índice"));
    let local = r.branch(address("example.org/article#links").unwrap());
    let external = r.branch(address("example.org/article?page=2").unwrap());
    let source = r.page.as_ref().unwrap();
    let target = local.page.as_ref().unwrap();
    assert!(Rc::ptr_eq(&source.doc, &target.doc));
    source.scroll.set(12);
    assert_eq!(target.scroll.get(), 0);
    assert!(external.loading() && external.page.is_none());
    assert!(!local.loading());
}
#[test]
fn history_is_bounded_and_new_navigation_replaces_the_forward_branch() {
    let mut r = Reader::default();
    for i in 0..MAX_HISTORY + 3 {
        r.navigate(address(&format!("example.org/{i}")).unwrap());
    }
    assert_eq!(r.history.len(), MAX_HISTORY);
    assert_eq!(r.history[0].url.path(), "/3");
    r.go(-3);
    r.navigate(address("example.org/branch").unwrap());
    r.go(1);
    assert_eq!(r.url().unwrap().path(), "/branch");
    assert_eq!(r.history.len(), MAX_HISTORY - 2);
}
