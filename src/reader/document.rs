//! A streaming HTML5 tokenizer feeding a bounded reading layout. It never
//! produces executable markup, fetches subresources or builds a recursive DOM.
use super::transport;
use html5ever::tokenizer::{
    BufferQueue, StartTag, Tag, Token, TokenSink, TokenSinkResult, Tokenizer, states::RawKind,
};
use std::{
    cell::RefCell,
    collections::HashMap,
    ops::Range,
    sync::atomic::{AtomicBool, Ordering},
    time::{Duration, Instant},
};
use url::Url;

const MAX_BLOCKS: usize = 6000;
const MAX_TEXT: usize = 384 * 1024; // UTF-16 units, also bounds line layout.
const MAX_LINKS: usize = 4096;
const MAX_URL_BYTES: usize = 384 * 1024;
const MAX_ANCHORS: usize = 2048;

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub(super) enum Style {
    #[default]
    Body,
    Heading,
    Subhead,
    Code,
    Quote,
    Item,
}

#[derive(Debug)]
pub(super) struct Link {
    pub range: Range<usize>,
    pub id: usize,
}
#[derive(Debug, Default)]
pub(super) struct Block {
    pub style: Style,
    pub text: Vec<u16>,
    pub links: Vec<Link>,
}
#[derive(Debug, Default)]
pub(super) struct Document {
    pub title: String,
    pub blocks: Vec<Block>,
    pub urls: Vec<Url>,
    pub anchors: HashMap<String, usize>,
    pub truncated: bool,
    pub reading_minutes: Option<usize>,
}

impl Document {
    fn estimate_minutes(&self) -> Option<usize> {
        if self.truncated {
            return None;
        }
        const WORDS_PER_MINUTE: usize = 200;
        let mut words = 0usize;
        let mut letters = 0usize;
        for block in &self.blocks {
            let mut in_word = false;
            for scalar in char::decode_utf16(block.text.iter().copied()) {
                let ch = scalar.ok()?;
                if ch.is_whitespace() {
                    in_word = false;
                } else if ch.is_alphanumeric() {
                    letters += 1;
                    words += usize::from(!in_word);
                    in_word = true;
                }
            }
        }
        // Whitespace is a poor word boundary for long unsegmented runs.
        (words > 0 && letters <= words * 20).then(|| words.div_ceil(WORDS_PER_MINUTE))
    }

    // Loaded tabs share immutable content and never grow these buffers again.
    fn finish(mut self) -> Self {
        self.reading_minutes = self.estimate_minutes();
        for block in &mut self.blocks {
            block.text.shrink_to_fit();
            block.links.shrink_to_fit();
        }
        self.blocks.shrink_to_fit();
        self.urls.shrink_to_fit();
        self
    }

    pub fn notice(title: &str, description: &str) -> Self {
        let mut doc = Self {
            title: title.into(),
            ..Self::default()
        };
        for (style, s) in [(Style::Heading, title), (Style::Body, description)] {
            doc.blocks.push(Block {
                style,
                text: s.encode_utf16().collect(),
                links: vec![],
            });
        }
        doc
    }
}

fn printable(c: char) -> bool {
    !c.is_control() && !matches!(c,'\u{202a}'..='\u{202e}'|'\u{2066}'..='\u{2069}'|'\u{feff}')
}

pub(super) fn plain(body: &str) -> Document {
    let mut doc = Document::default();
    let mut remaining = MAX_TEXT;
    for line in body.lines() {
        if doc.blocks.len() >= MAX_BLOCKS || remaining == 0 {
            doc.truncated = true;
            break;
        }
        let mut b = Block {
            style: Style::Code,
            ..Block::default()
        };
        for ch in line.chars().filter(|&c| printable(c) || c == '\t') {
            if ch.len_utf16() > remaining {
                doc.truncated = true;
                break;
            }
            remaining -= ch.len_utf16();
            let ch = if ch == '\t' { ' ' } else { ch };
            b.text.extend_from_slice(ch.encode_utf16(&mut [0; 2]));
        }
        doc.blocks.push(b);
        if doc.truncated {
            break;
        }
    }
    doc.finish()
}

#[derive(Default)]
struct Builder {
    doc: Document,
    line: Block,
    units: usize,
    url_bytes: usize,
    in_title: bool,
    title_done: bool,
    space: bool,
    link: Option<usize>,
    // Ignore whole subtrees without storing arbitrary tag names or depth.
    ignored: Option<(html5ever::LocalName, usize)>,
    main: Option<(html5ever::LocalName, usize)>,
    finished: bool,
}
impl Builder {
    fn flush(&mut self, style: Style) {
        if !self.line.text.is_empty() {
            if self.doc.blocks.len() < MAX_BLOCKS {
                self.doc.blocks.push(std::mem::take(&mut self.line));
            } else {
                self.doc.truncated = true;
            }
        }
        self.line.style = style;
        self.space = false;
    }

    fn write(&mut self, text: &str) {
        if self.ignored.is_some() {
            return;
        }
        if self.in_title {
            for c in text.chars() {
                if self.doc.title.len() >= 256 {
                    break;
                }
                if c.is_whitespace() {
                    self.doc.title.push(' ')
                } else if printable(c) {
                    self.doc.title.push(c)
                }
            }
            return;
        }
        for c in text.chars() {
            if self.units + 3 > MAX_TEXT || self.doc.truncated {
                self.doc.truncated = true;
                return;
            }
            if self.line.style == Style::Code && c == '\n' {
                self.flush(Style::Code);
                continue;
            }
            if c.is_whitespace() && self.line.style != Style::Code {
                self.space = !self.line.text.is_empty();
                continue;
            }
            let c = if c == '\t' { ' ' } else { c };
            if !printable(c) {
                continue;
            }
            let line = &mut self.line;
            let before = line.text.len();
            if self.space {
                line.text.push(32);
                self.space = false;
            }
            let start = line.text.len();
            line.text.extend_from_slice(c.encode_utf16(&mut [0; 2]));
            let end = line.text.len();
            self.units += end - before;
            if let Some(id) = self.link {
                if let Some(last) = line
                    .links
                    .last_mut()
                    .filter(|l| l.id == id && l.range.end == before)
                {
                    last.range.end = end;
                } else {
                    line.links.push(Link {
                        range: start..end,
                        id,
                    });
                }
            }
        }
    }

    fn add_url(&mut self, base: &Url, href: &str) -> Option<usize> {
        let href = href.trim();
        if href.is_empty()
            || href.len() > 8192
            || href.contains('\\')
            || href.chars().any(char::is_control)
            || self.doc.urls.len() >= MAX_LINKS
            || self.url_bytes >= MAX_URL_BYTES
        {
            return None;
        }
        let url = base.join(href).ok()?;
        if !transport::allowed(&url)
            || url.as_str().len() > MAX_URL_BYTES.saturating_sub(self.url_bytes)
        {
            return None;
        }
        self.url_bytes += url.as_str().len();
        self.doc.urls.push(url);
        Some(self.doc.urls.len() - 1)
    }

    fn tag(&mut self, base: &Url, tag: Tag) -> TokenSinkResult<()> {
        let start = tag.kind == StartTag;
        let name = &*tag.name;
        let result = match (start, name) {
            (true, "script") => TokenSinkResult::RawData(RawKind::ScriptData),
            (true, "style" | "iframe" | "xmp" | "noembed" | "noframes") => {
                TokenSinkResult::RawData(RawKind::Rawtext)
            }
            (true, "title" | "textarea") => TokenSinkResult::RawData(RawKind::Rcdata),
            _ => TokenSinkResult::Continue,
        };
        if let Some((target, depth)) = &mut self.ignored {
            if target == &tag.name {
                if start {
                    *depth += 1
                } else if *depth == 1 {
                    self.ignored = None
                } else {
                    *depth -= 1
                }
            }
            return result;
        }
        let attr = |key: &str| {
            tag.attrs
                .iter()
                .find(|a| &*a.name.local == key)
                .map(|a| &*a.value)
        };
        let container = matches!(
            name,
            "div"
                | "section"
                | "span"
                | "ul"
                | "ol"
                | "table"
                | "article"
                | "aside"
                | "header"
                | "a"
                | "p"
        );
        let widget = container
            && (matches!(
                attr("role"),
                Some("navigation" | "search" | "menu" | "toolbar" | "dialog" | "complementary")
            ) || attr("class").is_some_and(|classes| {
                classes.split_ascii_whitespace().any(|class| {
                    matches!(
                        class,
                        "dropdown"
                            | "infobox"
                            | "navbox"
                            | "sidebar"
                            | "breadcrumbs"
                            | "toc"
                            | "skip-link"
                            | "mw-editsection"
                    ) || class.ends_with("-dropdown")
                })
            }));
        if start
            && (matches!(
                name,
                "script"
                    | "style"
                    | "template"
                    | "noscript"
                    | "iframe"
                    | "noembed"
                    | "noframes"
                    | "textarea"
                    | "form"
                    | "select"
                    | "button"
                    | "nav"
                    | "aside"
                    | "footer"
                    | "canvas"
                    | "video"
                    | "audio"
                    | "object"
            ) || widget
                || (matches!(
                    name,
                    "div" | "section" | "p" | "span" | "ul" | "article" | "aside"
                ) && (attr("hidden").is_some() || attr("aria-hidden") == Some("true")))
                || (matches!(name, "svg" | "math") && !tag.self_closing))
        {
            self.ignored = Some((tag.name, 1));
            return result;
        }
        if let Some((element, depth)) = &mut self.main {
            if element == &tag.name {
                if start {
                    *depth += 1;
                } else if *depth == 1 {
                    self.finished = true;
                } else {
                    *depth -= 1;
                }
            }
        } else if start && (name == "main" || (container && attr("role") == Some("main"))) {
            // A semantic main landmark supersedes the masthead, language
            // selectors and other chrome. Retain the document title only.
            let title = std::mem::take(&mut self.doc.title);
            *self = Self {
                doc: Document {
                    title,
                    ..Document::default()
                },
                title_done: true,
                main: Some((tag.name.clone(), 1)),
                ..Self::default()
            };
        }
        if start
            && self.doc.anchors.len() < MAX_ANCHORS
            && let Some(id) = attr("id").filter(|s| !s.is_empty() && s.len() <= 160)
        {
            self.doc
                .anchors
                .entry(id.into())
                .or_insert(self.doc.blocks.len());
        }
        match name {
            "title" => {
                self.in_title = start && !self.title_done;
                if !start {
                    self.title_done = true;
                }
            }
            "a" => {
                self.link = if start {
                    attr("href").and_then(|h| self.add_url(base, h))
                } else {
                    None
                }
            }
            "br" => self.flush(self.line.style),
            "h1" | "h2" | "h3" | "h4" | "h5" | "h6" | "pre" | "blockquote" | "li" | "dt" | "p"
            | "tr" | "hr" | "div" | "section" | "article" | "header" | "main" | "ul" | "ol"
            | "dd" | "figcaption" | "figure" => {
                let style = match (start, name) {
                    (true, "h1") => Style::Heading,
                    (true, "h2" | "h3" | "h4" | "h5" | "h6" | "dt") => Style::Subhead,
                    (true, "pre") => Style::Code,
                    (true, "blockquote") => Style::Quote,
                    (true, "li") => Style::Item,
                    _ => Style::Body,
                };
                self.flush(style);
            }
            "td" | "th" if !start => self.write("  "),
            "img" if start && self.link.is_some() => {
                if let Some(alt) = attr("alt").filter(|s| s.len() <= 160) {
                    self.write(alt)
                }
            }
            _ => {}
        }
        result
    }
}

struct Sink<'a> {
    base: &'a Url,
    content: RefCell<Builder>,
}
impl TokenSink for Sink<'_> {
    type Handle = ();
    fn process_token(&self, token: Token, _: u64) -> TokenSinkResult<()> {
        let mut b = self.content.borrow_mut();
        if !b.doc.truncated && !b.finished {
            match token {
                Token::CharacterTokens(chars) => b.write(&chars),
                Token::TagToken(tag) => return b.tag(self.base, tag),
                _ => {}
            }
        }
        TokenSinkResult::Continue
    }
}

pub(super) fn html(
    url: &Url,
    body: &str,
    cancelled: &AtomicBool,
) -> Result<Document, &'static str> {
    let start = Instant::now();
    let tok = Tokenizer::new(
        Sink {
            base: url,
            content: RefCell::default(),
        },
        Default::default(),
    );
    let input = BufferQueue::default();
    let mut remaining = body;
    while !remaining.is_empty() {
        if cancelled.load(Ordering::Relaxed) {
            return Err("Leitura cancelada.");
        }
        if start.elapsed() > Duration::from_secs(2) {
            return Err("A página é complexa demais para a leitura.");
        }
        let (chunk, tail) = remaining.split_at(remaining.floor_char_boundary(4096));
        input.push_back(chunk.into());
        let _ = tok.feed(&input);
        remaining = tail;
        let builder = tok.sink.content.borrow();
        if builder.doc.truncated || builder.finished {
            break;
        }
    }
    tok.end();
    let mut b = tok.sink.content.into_inner();
    b.flush(Style::Body);
    b.doc.title = b.doc.title.split_whitespace().collect::<Vec<_>>().join(" ");
    if b.doc.blocks.is_empty() {
        return Err("Esta página não apresentou texto legível.");
    }
    Ok(b.doc.finish())
}
#[cfg(test)]
mod tests {
    use super::*;

    fn parse(s: &str) -> Document {
        html(
            &Url::parse("https://www.example.org/articles/one").unwrap(),
            s,
            &AtomicBool::new(false),
        )
        .unwrap()
    }

    #[test]
    fn reading_minutes_round_up_by_visible_words() {
        for (words, minutes) in [(1, 1), (200, 1), (201, 2), (400, 2), (401, 3)] {
            let doc = plain(&"ação\t—  🪐\n".repeat(words));
            assert_eq!(doc.reading_minutes, Some(minutes), "{words} words");
        }
    }

    #[test]
    fn reading_minutes_only_count_final_article_content() {
        let discarded = "fora ".repeat(300);
        let doc = parse(&format!(
            "<p>{discarded}</p><main><p>{}a<b>ção</b></p><p>fim</p></main>",
            "texto ".repeat(198)
        ));
        assert_eq!(doc.reading_minutes, Some(1));
    }

    #[test]
    fn reading_minutes_omit_empty_unsegmented_and_notice_text() {
        assert_eq!(plain("   —  🪐").reading_minutes, None);
        assert_eq!(plain(&"東京".repeat(100)).reading_minutes, None);
        assert_eq!(Document::notice("Erro", "Aviso").reading_minutes, None);
    }

    #[test]
    fn finished_articles_release_buffer_growth_space() {
        fn spare_bytes<T>(items: &Vec<T>) -> usize {
            (items.capacity() - items.len()) * size_of::<T>()
        }

        let text = "Uma linha de leitura com referências para outras seções do artigo.";
        let html = parse(&format!("<p>{text} <a href='/mais'>Mais</a></p>").repeat(1500));
        let plain = plain(&format!("{text}\n").repeat(1500));
        let spare = [html, plain].map(|doc| {
            assert_eq!(doc.blocks.len(), 1500);
            spare_bytes(&doc.blocks)
                + spare_bytes(&doc.urls)
                + doc
                    .blocks
                    .iter()
                    .map(|b| spare_bytes(&b.text) + spare_bytes(&b.links))
                    .sum::<usize>()
        });
        assert_eq!(spare, [0, 0], "unused vector bytes in HTML and plain text");
    }

    #[test]
    fn prefers_the_main_article_over_navigation_widgets_and_related_sections() {
        for (tag, attr) in [("main", ""), ("section", "role='main'")] {
            let doc = parse(&format!(
                "<title>Leitura</title><header>Menu</header><{tag} {attr}><h1>Título</h1><div class='language-dropdown'><div>Idioma</div></div><p>Conteúdo</p></{tag}><section>Outros artigos</section>"
            ));
            assert_eq!(doc.title, "Leitura");
            assert_eq!(doc.blocks.len(), 2);
            assert_eq!(String::from_utf16(&doc.blocks[1].text).unwrap(), "Conteúdo");
        }
    }
    #[test]
    fn semantic_blocks_keep_entities_and_inline_link_offsets() {
        let d = parse(
            r#"<title>Olá &amp; mundo</title><h1>Um título</h1><p>Olá 🌐 <a href="../two?q=a&amp;x=b">próximo <strong>texto</strong></a>!</p>"#,
        );
        assert_eq!(d.title, "Olá & mundo");
        assert_eq!(d.blocks[0].style, Style::Heading);
        let b = &d.blocks[1];
        assert_eq!(
            String::from_utf16(&b.text).unwrap(),
            "Olá 🌐 próximo texto!"
        );
        let link = &b.links[0];
        assert_eq!(
            String::from_utf16(&b.text[link.range.clone()]).unwrap(),
            "próximo texto"
        );
        assert_eq!(
            d.urls[link.id].as_str(),
            "https://www.example.org/two?q=a&x=b"
        );
    }

    #[test]
    fn active_content_and_unsafe_schemes_never_become_actions() {
        let d = parse(
            r#"<script>if (a < b) "<a href='/bad'>foo</a>"</script>
          <style>p {color: red}</style><template><a href="/bad">bad</a></template>
          <nav>menu</nav><form><input value="unused"><textarea>private</textarea></form>
          <p hidden>hidden</p><p><a href="javascript:alert(1)">JS</a> <a href="file:///c:/x">arquivo</a>
          <a href="http://example.org/">HTTP</a> <a href="https://a@example.org/">user</a></p>"#,
        );
        assert_eq!(d.blocks.len(), 1);
        assert_eq!(
            String::from_utf16(&d.blocks[0].text).unwrap(),
            "JS arquivo HTTP user"
        );
        assert!(d.urls.is_empty());
    }

    #[test]
    fn plain_text_is_literal_and_never_resolves_markup() {
        let d = plain("<a href='/x'>a</a>\r\n  Rust ♥");
        assert!(d.urls.is_empty());
        assert_eq!(
            String::from_utf16(&d.blocks[0].text).unwrap(),
            "<a href='/x'>a</a>"
        );
        assert_eq!(String::from_utf16(&d.blocks[1].text).unwrap(), "  Rust ♥");
    }

    #[test]
    fn oversized_and_cancelled_pages_are_bounded() {
        let d = parse(&"<p>Olá 🌐</p>".repeat(MAX_BLOCKS + 1));
        assert!(d.truncated);
        assert_eq!(d.reading_minutes, None);
        assert!(d.blocks.len() <= MAX_BLOCKS);
        let d = plain(&"🌐".repeat(MAX_TEXT));
        assert!(d.truncated);
        assert!(d.blocks.iter().all(|b| String::from_utf16(&b.text).is_ok()));
        assert!(
            html(
                &Url::parse("https://example.org").unwrap(),
                "hello",
                &AtomicBool::new(true)
            )
            .is_err()
        );
    }
    #[test]
    fn link_budget_counts_the_resolved_url() {
        let base = Url::parse("https://example.org/").unwrap();
        let mut builder = Builder {
            url_bytes: MAX_URL_BYTES - base.as_str().len(),
            ..Builder::default()
        };
        assert_eq!(builder.add_url(&base, "/x"), None);
        assert_eq!(builder.add_url(&base, "/"), Some(0));
        assert_eq!(builder.url_bytes, MAX_URL_BYTES);
    }
    #[test]
    fn html5_raw_text_and_titles_cross_utf8_chunks() {
        let d = parse(&format!(
            "<title>teste</title><script>{}</script><p>Caf&eacute; e pão</p>",
            "á🌐& ".repeat(2000)
        ));
        assert_eq!(String::from_utf16(&d.blocks[0].text).unwrap(), "Café e pão");
        assert_eq!(d.blocks.len(), 1);
    }
}
