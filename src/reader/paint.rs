//! Only the visible document has a scene and interactive regions. Reuse
//! recent line breaks, never offscreen bitmaps, GDI objects or page text.
mod gdi;

use super::{
    Page,
    document::{Document, Style},
};
use crate::{Msg, native::post};
use gdi::{Canvas, Draw};
use std::{
    cell::RefCell,
    ops::Range,
    rc::{Rc, Weak},
    time::{Duration, Instant},
};
use windows::Win32::Graphics::Gdi::HDC;

thread_local! {
    static FRONT: RefCell<Option<Scene>> = const { RefCell::new(None) };
    static RECENT: RefCell<Recent> = const { RefCell::new(Recent(Vec::new())) };
}

// A round trip across ten text tabs should not remeasure a long article
// when the smaller layouts still fit under the same cap.
const MAX_RECENT: usize = 12;
const MAX_LAYOUT_BYTES: usize = 1024 * 1024;
struct Recent(Vec<(Weak<Page>, Layout)>);

impl Recent {
    fn prune(&mut self) {
        self.0.retain(|(key, _)| key.strong_count() != 0);
    }
    fn switch(&mut self, old: Option<Scene>, new: Option<&Rc<Page>>) -> Layout {
        if let Some(s) = old
            && Rc::strong_count(&s.page) > 1
            && s.layout.width > 0
            && s.layout.bytes() <= MAX_LAYOUT_BYTES
        {
            self.0.push((Rc::downgrade(&s.page), s.layout));
        }
        let found = new.and_then(|page| {
            self.0
                .iter()
                .position(|(key, _)| key.as_ptr() == Rc::as_ptr(page))
        });
        let layout = found.map(|i| self.0.remove(i).1).unwrap_or_default();
        while self.0.len() > MAX_RECENT
            || self.0.iter().map(|(_, l)| l.bytes()).sum::<usize>() > MAX_LAYOUT_BYTES
        {
            self.0.remove(0);
        }
        layout
    }
}

pub(super) fn bind(page: Option<&Rc<Page>>, tab: u64, generation: u64) {
    FRONT.with_borrow_mut(|front| {
        RECENT.with_borrow_mut(Recent::prune);
        if let (Some(s), Some(p)) = (front.as_ref(), page)
            && s.tab == tab
            && s.generation == generation
            && Rc::ptr_eq(&s.page, p)
        {
            return;
        }
        let layout = RECENT.with_borrow_mut(|cache| cache.switch(front.take(), page));
        *front = page.map(|page| Scene {
            tab,
            generation,
            #[cfg(feature = "dev-mcp")]
            bound_at: std::time::Instant::now(),
            #[cfg(feature = "dev-mcp")]
            first_paint_us: None,
            page: page.clone(),
            hint: ReadingHint::new(page.doc.reading_minutes),
            layout,
            hits: vec![],
            hover: None,
            focus: None,
            pressed: None,
        });
    })
}

// Keep a single UTF-16 label for the visible page. Scrolling should not
// allocate or format the estimate on every repaint.
struct ReadingHint {
    label: Box<[u16]>,
    base: usize,
}

impl ReadingHint {
    fn new(minutes: Option<usize>) -> Self {
        let mut label: Vec<_> =
            "Leitura em Rust     /     Tab percorre links     ·     F9 abre o site completo"
                .encode_utf16()
                .collect();
        let base = label.len();
        if let Some(minutes) = minutes {
            label.extend(format!("     ·     ≈ {minutes} min de leitura").encode_utf16());
        }
        Self {
            label: label.into_boxed_slice(),
            base,
        }
    }

    fn fitted(&self, fit: usize) -> &[u16] {
        if fit >= self.label.len() {
            &self.label
        } else {
            &self.label[..fit.min(self.base)]
        }
    }
}

struct Scene {
    tab: u64,
    generation: u64,
    #[cfg(feature = "dev-mcp")]
    bound_at: std::time::Instant,
    #[cfg(feature = "dev-mcp")]
    first_paint_us: Option<u64>,
    page: Rc<Page>,
    hint: ReadingHint,
    layout: Layout,
    hits: Vec<Hit>,
    hover: Option<usize>,
    focus: Option<usize>,
    pressed: Option<(usize, bool)>,
}

// From binding a loaded document to finishing the first Rust draw. This
// excludes the network and the final Windows compositor / display refresh.
#[cfg(feature = "dev-mcp")]
pub(crate) fn first_paint_us() -> Option<u64> {
    FRONT.with_borrow(|front| front.as_ref().and_then(|s| s.first_paint_us))
}

#[cfg(feature = "dev-mcp")]
pub(crate) fn first_hit() -> Option<(i32, i32)> {
    FRONT.with_borrow(|front| {
        let hit = front.as_ref()?.hits.first()?;
        Some((
            hit.x.start.midpoint(hit.x.end),
            hit.y.start.midpoint(hit.y.end),
        ))
    })
}

struct Hit {
    x: Range<i32>,
    y: Range<i32>,
    link: usize,
}

// Exact UTF-16 offsets can exceed 64 Ki units within a single block.
// The tokenizer caps block count at 6000 and the canvas caps DPI at 8x.
struct Line {
    block: u16,
    text: Range<u32>,
    top: i32,
    height: u16,
}
const _: () = assert!(size_of::<Line>() == 16);
struct Cursor {
    block: usize,
    pos: usize,
    direct: Option<bool>,
    y: i32,
    due: Instant,
}

enum Target {
    Relative(i32, i32),
    End,
}

#[derive(Default)]
struct Layout {
    more: Option<Cursor>,
    target: Option<Target>,
    failed: bool,
    width: i32,
    scale: f32,
    lines: Vec<Line>,
    links: Vec<(u32, i32)>,
    height: i32,
    viewport: i32,
    top: i32,
}

// Prefer word boundaries. For a long URL or CJK text, always progress
// without splitting a supplementary character across two Win32 calls.
fn wrap(text: &[u16], fit: usize) -> usize {
    if fit >= text.len() {
        return text.len();
    }
    let mut n = fit;
    if (0xdc00..=0xdfff).contains(&text[n]) && n > 0 {
        n -= 1
    }
    if n == 0 {
        return if (0xd800..=0xdbff).contains(&text[0]) {
            2.min(text.len())
        } else {
            1
        };
    }
    if text[n] == 32 {
        return n;
    }
    text[..n]
        .iter()
        .rposition(|&c| c == 32)
        .filter(|&p| p > 0)
        .unwrap_or(n)
}

fn indent(style: Style) -> i32 {
    match style {
        Style::Item | Style::Quote => 24,
        Style::Code => 12,
        _ => 0,
    }
}
impl Layout {
    fn bytes(&self) -> usize {
        self.lines.capacity() * size_of::<Line>() + self.links.capacity() * size_of::<(u32, i32)>()
    }
    fn new(c: &Canvas, width: i32) -> Self {
        Self {
            width,
            scale: c.scale,
            more: Some(Cursor {
                block: 0,
                pos: 0,
                direct: None,
                y: c.px(24),
                due: Instant::now(),
            }),
            ..Self::default()
        }
    }

    // Resume with the same measurement mode for this immutable block only.
    // Neither the device context nor the width buffer survives a yield.
    fn advance(&mut self, doc: &Document, c: &mut Canvas, first: i32, budget: Duration) -> Draw {
        let Some(mut cursor) = self.more.take() else {
            return Ok(());
        };
        let started = Instant::now();
        let mut y = cursor.y;
        let mut widths = Vec::new();
        for (index, b) in doc.blocks.iter().enumerate().skip(cursor.block) {
            let (before, line, after) = match b.style {
                Style::Heading => (16, 43, 12),
                Style::Subhead => (16, 34, 9),
                Style::Code => (1, 24, 1),
                Style::Quote => (7, 31, 14),
                Style::Body => (2, 31, 12),
                Style::Item => (2, 29, 5),
            };
            let height = c.px(line);
            let available = (self.width - c.px(indent(b.style) * 2)).max(1);
            c.font(b.style)?;
            let mut pos = if index == cursor.block { cursor.pos } else { 0 };
            if pos == 0 {
                y += c.px(before);
            }
            let from = b.links.partition_point(|l| l.range.start < pos);
            let mut links = b.links[from..].iter().peekable();
            let mut fitter = gdi::LineFitter::new(&b.text, &mut widths, cursor.direct.take());
            while pos < b.text.len() {
                let rem = &b.text[pos..];
                let n = fitter.fit(c, pos, available)?;
                let end = pos + wrap(rem, n);
                while let Some(link) = links.next_if(|link| link.range.start < end) {
                    let link_id = u32::try_from(link.id).map_err(|_| ())?;
                    if self.links.last().is_none_or(|&(id, _)| id != link_id) {
                        self.links.push((link_id, y));
                    }
                }
                self.lines.push(Line {
                    block: u16::try_from(index).map_err(|_| ())?,
                    text: u32::try_from(pos).map_err(|_| ())?
                        ..u32::try_from(end).map_err(|_| ())?,
                    top: y,
                    height: u16::try_from(height).map_err(|_| ())?,
                });
                y += height;
                pos = end;
                if b.style != Style::Code {
                    while b.text.get(pos) == Some(&32) {
                        pos += 1;
                    }
                }
                if self.lines.len().is_multiple_of(8) && y >= first && started.elapsed() >= budget {
                    // pos == text.len() resumes at the paragraph's bottom margin.
                    self.more = Some(Cursor {
                        block: index,
                        pos,
                        direct: Some(fitter.direct),
                        y,
                        due: Instant::now() + Duration::from_millis(5),
                    });
                    self.height = y;
                    return Ok(());
                }
            }
            if b.text.is_empty() {
                y += height
            }
            y += c.px(after);
        }
        self.height = y + c.px(45);
        Ok(())
    }
    fn max_scroll(&self) -> i32 {
        (self.height - self.viewport).max(0)
    }
}

impl Scene {
    fn draw(&mut self, c: &mut Canvas, width: i32, top: i32, height: i32) -> Draw {
        let column = c.px(744).min(width - c.px(60)).max(1);
        let left = (width - column) / 2;
        let bottom = height - c.px(31);
        if bottom <= top || column < c.px(110) {
            self.invalidate();
            return Ok(());
        }
        if self.layout.width != column
            || self.layout.scale != c.scale
            || self.layout.viewport != bottom - top
            || self.layout.top != top
        {
            self.clear_input();
        }
        let doc = &self.page.doc;
        let old = &self.layout;
        if old.width != column || old.scale != c.scale {
            let mut next = Layout::new(c, column);
            next.advance(doc, c, 2 * (bottom - top), Duration::from_millis(6))?;
            let scroll = self.page.scroll.get();
            next.target = self.layout.target.take().or_else(|| {
                (scroll > 0 && self.layout.height > 0 && self.layout.more.is_none())
                    .then_some(Target::Relative(scroll, self.layout.height))
            });
            self.layout = next;
            if self.layout.more.is_some() {
                // The native WM_PAINT callback needs to wake Tao just once.
                post(Msg::ReaderLayout);
            }
        }
        self.layout.viewport = bottom - top;
        self.layout.top = top;
        if self.layout.more.is_none()
            && let Some(target) = self.layout.target.take()
        {
            let scroll = match target {
                Target::End => self.layout.max_scroll(),
                Target::Relative(pos, height) => {
                    (i64::from(pos) * i64::from(self.layout.height) / i64::from(height)) as i32
                }
            };
            self.page.scroll.set(scroll);
        }
        let layout = &self.layout;
        if let Some(block) = self.page.jump.get()
            && let Some(line) = layout.lines.get(
                layout
                    .lines
                    .partition_point(|l| usize::from(l.block) < block),
            )
        {
            self.page.scroll.set((line.top - c.px(12)).max(0));
            self.page.jump.set(None);
        }
        let complete = layout.more.is_none();
        if complete {
            self.page.jump.set(None);
        }
        let scroll = self.page.scroll.get().clamp(0, layout.max_scroll());
        if complete {
            self.page.scroll.set(scroll);
        }
        // The shell can supply a separate surface for just the address
        // strip. Keep the previous text hit boxes and avoid a second layout.
        if !c.visible(width, top, bottom) {
            return self.draw_status(c, width, bottom, height, scroll);
        }
        self.hits.clear();
        let begin = layout
            .lines
            .partition_point(|l| l.top + i32::from(l.height) <= scroll);
        for line in &layout.lines[begin..] {
            let y = top + line.top - scroll;
            if y >= bottom {
                break;
            }
            let block = &doc.blocks[usize::from(line.block)];
            let line_height = i32::from(line.height);
            let mut x = left + c.px(indent(block.style));
            c.font(block.style)?;
            let color = match block.style {
                Style::Heading | Style::Subhead => 0xf4f7ff,
                Style::Code => {
                    c.fill(left, y - c.px(1), column, line_height + c.px(2), 0x19243a)?;
                    0xa7e5cf
                }
                Style::Quote => {
                    c.fill(left, y, c.px(3), line_height, 0x668dcc)?;
                    0xc1cce1
                }
                Style::Item => {
                    if line.text.start == 0 {
                        c.text(left, y, &[0x2022], 0x85b9ff)?;
                    }
                    0xdfe6f5
                }
                Style::Body => 0xdfe6f5,
            };
            let mut pos = line.text.start as usize;
            let end = line.text.end as usize;
            let first = block.links.partition_point(|l| l.range.end <= pos);
            for link in &block.links[first..] {
                if link.range.start >= end {
                    break;
                }
                let a = pos.max(link.range.start);
                let b = end.min(link.range.end);
                let before = &block.text[pos..a];
                c.text(x, y, before, color)?;
                x += c.measure(before)?;
                let text = &block.text[a..b];
                let size = c.measure(text)?;
                let hot = Some(link.id) == self.hover || Some(link.id) == self.focus;
                if hot {
                    c.fill(x, y, size, line_height, 0x253f61)?;
                }
                c.text(x, y, text, if hot { 0xf0faff } else { 0x8dc4ff })?;
                c.fill(
                    x,
                    y + line_height - c.px(6),
                    size,
                    if hot { c.px(1).max(1) } else { 1 },
                    if hot { 0x9bcfff } else { 0x52749c },
                )?;
                self.hits.push(Hit {
                    x: x..x + size,
                    y: y.max(top)..(y + line_height).min(bottom),
                    link: link.id,
                });
                x += size;
                pos = b;
            }
            c.text(x, y, &block.text[pos..end], color)?;
        }
        let max = layout.max_scroll();
        if complete && !layout.failed && max > 0 {
            let track = layout.viewport;
            let thumb = ((track as i64 * track as i64 / layout.height as i64) as i32)
                .clamp(c.px(20).min(track), track);
            let y = top + (scroll as i64 * (track - thumb) as i64 / max as i64) as i32;
            c.fill(width - c.px(8), y, c.px(4), thumb, 0x577095)?;
        }
        if c.visible(width, bottom, height) {
            self.draw_status(c, width, bottom, height, scroll)?;
        }
        Ok(())
    }

    fn draw_status(
        &self,
        c: &mut Canvas,
        width: i32,
        bottom: i32,
        height: i32,
        scroll: i32,
    ) -> Draw {
        let doc = &self.page.doc;
        let layout = &self.layout;
        let complete = layout.more.is_none();
        let max = layout.max_scroll();
        c.fill(0, bottom, width, height - bottom, 0x141c2c)?;
        c.caption()?;
        let status = if let Some(url) = self.hover.or(self.focus).and_then(|i| doc.urls.get(i)) {
            Some(url.as_str())
        } else if layout.failed {
            Some("Falha na exibição de parte do texto  ·  F9 abre o site completo")
        } else if !complete {
            Some("Calculando a posição do texto…")
        } else if doc.truncated {
            Some("Texto parcial  ·  Abra o site completo para continuar")
        } else {
            None
        };
        let available = (width - c.px(105)).max(1);
        let message;
        let text = if let Some(status) = status {
            message = status.encode_utf16().take(512).collect::<Vec<_>>();
            &message[..c.fit(&message, available)?]
        } else {
            self.hint.fitted(c.fit(&self.hint.label, available)?)
        };
        c.text(c.px(18), bottom + c.px(7), text, 0xa9b8d2)?;
        let percent = if max == 0 {
            100
        } else {
            i64::from(scroll) * 100 / i64::from(max)
        };
        if complete && !layout.failed {
            let progress: Vec<_> = format!("{percent}%").encode_utf16().collect();
            c.text(width - c.px(59), bottom + c.px(7), &progress, 0x93dbc5)?;
        }
        Ok(())
    }

    fn scroll(&mut self, offset: i32) {
        self.page.jump.set(None);
        self.layout.target = None;
        self.page
            .scroll
            .set(offset.clamp(0, self.layout.max_scroll()));
        self.clear_input();
    }
    fn invalidate(&mut self) {
        self.layout = Layout::default();
        self.clear_input();
    }
    fn clear_input(&mut self) {
        self.hover = None;
        self.focus = None;
        self.pressed = None;
        self.hits.clear();
    }
    fn cycle(&mut self, prev: bool) {
        let links = &self.layout.links;
        let count = links.len();
        if count == 0 {
            return;
        }
        let current = self
            .focus
            .and_then(|id| links.iter().position(|entry| entry.0 as usize == id));
        let scroll = self.page.scroll.get();
        let first = links.partition_point(|&(_, y)| y < scroll);
        let at = match (current, prev) {
            (Some(i), true) => (i + count - 1) % count,
            (Some(i), false) => (i + 1) % count,
            (None, true) => (first + count - 1) % count,
            (None, false) => first % count,
        };
        let (id, y) = links[at];
        if y < scroll || y + (40. * self.layout.scale) as i32 > scroll + self.layout.viewport {
            self.scroll(y - self.layout.viewport / 3);
        }
        self.focus = Some(id as usize);
        self.hover = None;
    }
    fn open(&self, index: usize, background: bool) {
        post(Msg::ReadLink(super::LinkAction {
            tab: self.tab,
            generation: self.generation,
            index,
            background,
        }))
    }

    // 1 = consumed, 2 = repaint, 4 = hand cursor. Pointer and keyboard
    // events only act on this tab's current layout, never on foreign HWNDs.
    fn input(&mut self, event: i32, a: i32, b: i32) -> i32 {
        let delta = (48. * self.layout.scale) as i32;
        let screen = (self.layout.viewport - delta).max(delta);
        let offset = self.page.scroll.get();
        match event {
            1..=3 | 6..=7 => {
                let down = matches!(event, 2 | 6);
                let background = matches!(event, 6 | 7);
                let hit = self
                    .hits
                    .iter()
                    .find(|h| h.x.contains(&a) && h.y.contains(&b))
                    .map(|h| h.link);
                if down {
                    self.pressed = hit.map(|id| (id, background));
                }
                if down || (hit.is_some() && hit != self.focus) {
                    self.focus = None;
                }
                if matches!(event, 3 | 7)
                    && let Some((i, was_background)) = self.pressed.take()
                    && was_background == background
                    && hit == Some(i)
                {
                    self.open(i, background)
                }
                let changed = hit != self.hover;
                self.hover = hit;
                return 1 | if changed || down { 2 } else { 0 } | if hit.is_some() { 4 } else { 0 };
            }
            4 => self.scroll(offset - (a.clamp(-1200, 1200) * delta * 2) / 120),
            5 => match a {
                9 => self.cycle(b != 0), // Tab
                13 => {
                    if let Some(id) = self.focus {
                        self.open(id, b == 2)
                    }
                }
                32 if b != 0 => self.scroll(offset - screen),
                32 | 34 => self.scroll(offset + screen),
                33 => self.scroll(offset - screen),
                35 if self.layout.more.is_some() => {
                    self.page.jump.set(None);
                    self.layout.target = Some(Target::End);
                    self.clear_input();
                }
                35 => self.scroll(self.layout.max_scroll()),
                36 => self.scroll(0),
                38 => self.scroll(offset - delta),
                40 => self.scroll(offset + delta),
                _ => return 0,
            },
            _ => return 0,
        }
        3
    }
}

pub(crate) fn deadline() -> Option<Instant> {
    FRONT.with_borrow(|s| s.as_ref()?.layout.more.as_ref().map(|c| c.due))
}

pub(crate) fn advance() -> bool {
    FRONT.with_borrow_mut(|view| {
        let Some(scene) = view.as_mut() else {
            return false;
        };
        let layout = &mut scene.layout;
        if gdi::measure_with(layout.scale, |c| {
            layout.advance(&scene.page.doc, c, 0, Duration::from_millis(5))
        })
        .is_err()
        {
            // Leave the visible text usable and flag the partial document.
            // A failing DC must not cause continuous retries on the UI thread.
            layout.more = None;
            layout.failed = true;
        }
        layout.more.is_none()
    })
}

// SAFETY: this executable owns the symbol; the C++ shell supplies a live
// borrowed paint DC only on the UI thread, after its Graphics object drops.
// The handle never escapes this callback and no unwind may cross the C ABI.
#[unsafe(no_mangle)]
unsafe extern "C" fn vh_reader_paint(
    dc: HDC,
    width: i32,
    top: i32,
    height: i32,
    scale: f32,
) -> i32 {
    std::panic::catch_unwind(|| {
        FRONT
            .try_with(|slot| {
                let Ok(mut scene) = slot.try_borrow_mut() else {
                    return 0;
                };
                let Some(s) = scene.as_mut() else { return 0 };
                let drawn = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    // SAFETY: the shell owns the DC for this entire synchronous call.
                    let mut c = unsafe { Canvas::borrow(dc, scale, width, top, height) }?;
                    s.draw(&mut c, width, top, height)
                }));
                if matches!(drawn, Ok(Ok(()))) {
                    #[cfg(feature = "dev-mcp")]
                    if s.first_paint_us.is_none() && s.layout.viewport > 0 {
                        s.first_paint_us = s.bound_at.elapsed().as_micros().try_into().ok();
                    }
                    1
                } else {
                    s.invalidate();
                    -1
                }
            })
            .unwrap_or(0)
    })
    .unwrap_or(-1)
}

/// Physical coordinates, copied by value across the C ABI. Empty bounds
/// request the original full repaint (scroll, layout or keyboard changes).
#[repr(C)]
#[derive(Default)]
pub(super) struct ReaderInput {
    pub(super) flags: i32,
    top: i32,
    bottom: i32,
    footer: i32,
}

impl Scene {
    fn dispatch(&mut self, event: i32, a: i32, b: i32) -> ReaderInput {
        let before = [self.hover, self.focus];
        let flags = self.input(event, a, b);
        let mut reply = ReaderInput {
            flags,
            ..Default::default()
        };
        if flags & 2 != 0 && matches!(event, 1..=3 | 6..=7) {
            // A link can wrap onto several lines. Include both the old and
            // new highlights, even when the pointer takes over from Tab.
            let after = [self.hover, self.focus];
            let footer = self.layout.top + self.layout.viewport;
            let mut top = footer;
            let mut bottom = self.layout.top;
            for h in &self.hits {
                if before.contains(&Some(h.link)) || after.contains(&Some(h.link)) {
                    top = top.min(h.y.start);
                    bottom = bottom.max(h.y.end);
                }
            }
            if top < bottom {
                let margin = (self.layout.scale * 3.).ceil() as i32;
                reply.top = (top - margin).max(self.layout.top);
                reply.bottom = (bottom + margin).min(footer);
                reply.footer = footer;
            }
        }
        reply
    }
}

// SAFETY: scalar coordinates and action tags, no borrowed state from C++.
#[unsafe(no_mangle)]
pub(super) extern "C" fn vh_reader_input(event: i32, a: i32, b: i32) -> ReaderInput {
    std::panic::catch_unwind(|| {
        FRONT
            .try_with(|slot| {
                let Ok(mut scene) = slot.try_borrow_mut() else {
                    return ReaderInput::default();
                };
                scene
                    .as_mut()
                    .map(|s| s.dispatch(event, a, b))
                    .unwrap_or_default()
            })
            .unwrap_or_default()
    })
    .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn narrow_footer_never_shows_a_partial_estimate() {
        let hint = ReadingHint::new(Some(12));
        let plain = ReadingHint::new(None);
        for fit in 0..hint.label.len() {
            assert_eq!(hint.fitted(fit), plain.fitted(fit));
        }
        assert!(
            String::from_utf16(hint.fitted(hint.label.len()))
                .unwrap()
                .ends_with("≈ 12 min de leitura")
        );
    }

    #[test]
    fn long_paragraph_preserves_offsets_with_a_compact_layout() {
        let text = "Amostra de texto com acentos e 🪐. ".repeat(2400);
        let doc = Document::notice("Texto longo", text.trim_end());
        let layout = gdi::measure_with(2., |c| {
            let mut layout = Layout::new(c, 620);
            layout.advance(&doc, c, 0, Duration::MAX)?;
            Ok(layout)
        })
        .unwrap();
        assert!(layout.lines.last().unwrap().text.end as usize > 65535);
        assert_eq!(
            layout.lines.last().unwrap().text.end as usize,
            text.trim_end().encode_utf16().count()
        );
        assert!(layout.bytes() <= layout.lines.capacity() * 16);
    }

    #[test]
    fn a_ten_tab_round_trip_can_reuse_every_small_layout() {
        let mut pages = Vec::new();
        for tab in 1..=10 {
            let mut r = crate::reader::Reader::default();
            r.display(Document::notice("Exemplo", "Texto"));
            r.show(tab);
            FRONT.with_borrow_mut(|front| {
                let layout = &mut front.as_mut().unwrap().layout;
                layout.width = tab as i32 + 200;
                layout.lines.reserve_exact(64);
            });
            pages.push(r);
        }
        for (index, r) in pages.iter().enumerate() {
            r.show(index as u64 + 1);
            FRONT.with_borrow(|s| assert_eq!(s.as_ref().unwrap().layout.width, index as i32 + 201));
        }
        drop(pages);
        bind(None, 0, 0);
        RECENT.with_borrow(|cache| assert!(cache.0.is_empty()));
    }

    #[test]
    fn hidden_layouts_are_bounded_and_cannot_keep_a_closed_document_alive() {
        let mut pages = Vec::new();
        for tab in 1..=6 {
            let mut r = crate::reader::Reader::default();
            r.display(Document::notice("Exemplo", "Texto"));
            r.show(tab);
            FRONT.with_borrow_mut(|front| {
                let layout = &mut front.as_mut().unwrap().layout;
                layout.width = tab as i32;
                layout
                    .lines
                    .reserve_exact(MAX_LAYOUT_BYTES / (2 * size_of::<Line>()));
            });
            pages.push(r);
        }
        bind(None, 0, 0);
        RECENT.with_borrow(|cache| {
            assert!(cache.0.len() <= 2);
            assert!(cache.0.iter().map(|(_, l)| l.bytes()).sum::<usize>() <= MAX_LAYOUT_BYTES);
        });
        pages[5].show(6);
        FRONT.with_borrow(|s| assert_eq!(s.as_ref().unwrap().layout.width, 6));
        pages[0].show(1);
        FRONT.with_borrow(|s| assert_eq!(s.as_ref().unwrap().layout.width, 0));
        drop(pages);
        bind(None, 0, 0);
        RECENT.with_borrow(|cache| assert!(cache.0.is_empty()));
    }
    #[test]
    fn pointer_damage_includes_wrapped_lines_and_previous_keyboard_focus() {
        let mut reader = crate::reader::Reader::default();
        reader.display(Document::notice("Título", "Texto"));
        reader.show(1);
        FRONT.with_borrow_mut(|front| {
            let s = front.as_mut().unwrap();
            s.layout.top = 40;
            s.layout.viewport = 400;
            s.layout.scale = 2.;
            s.hits = vec![
                Hit {
                    x: 5..50,
                    y: 50..80,
                    link: 1,
                },
                Hit {
                    x: 5..50,
                    y: 80..110,
                    link: 1,
                },
                Hit {
                    x: 5..50,
                    y: 160..190,
                    link: 2,
                },
                Hit {
                    x: 5..50,
                    y: 240..270,
                    link: 3,
                },
            ];
            s.focus = Some(2);
            let hit = s.dispatch(1, 10, 95);
            assert_eq!(
                (hit.flags, hit.top, hit.bottom, hit.footer),
                (7, 44, 196, 440)
            );
            assert_eq!(s.dispatch(1, 10, 52).flags, 5);
            let leave = s.dispatch(1, -1, -1);
            assert_eq!(
                (leave.flags, leave.top, leave.bottom, leave.footer),
                (3, 44, 116, 440)
            );
            let wheel = s.dispatch(4, -120, 0);
            assert_eq!((wheel.flags, wheel.top, wheel.bottom), (3, 0, 0));
        });
        bind(None, 0, 0);
    }
    #[test]
    fn pointer_and_keyboard_cannot_choose_two_different_links() {
        let mut reader = crate::reader::Reader::default();
        reader.display(Document::notice("Título", "Texto"));
        reader.show(1);
        FRONT.with_borrow_mut(|state| {
            let scene = state.as_mut().unwrap();
            scene.layout.links = vec![(0, 0), (1, 30)];
            scene.layout.viewport = 300;
            scene.layout.scale = 1.;
            scene.hits.push(Hit {
                x: 0..100,
                y: 30..60,
                link: 1,
            });
            scene.input(5, 9, 0);
            assert_eq!(scene.focus, Some(0));
            scene.input(1, 10, 40);
            assert_eq!(scene.hover, Some(1));
            assert_eq!(scene.focus, None);
            scene.scroll(0);
            assert!(scene.hover.is_none() && scene.hits.is_empty());
        });
        bind(None, 0, 0);
    }
    #[test]
    fn resumed_layout_classifies_each_long_block_once() {
        let text = ["Uma linha de texto. ", "مرحبا بالعالم ", "café 🪐 "]
            .map(|s| s.repeat(320))
            .join("\n");
        let doc = crate::reader::document::plain(&text);
        let layout = gdi::measure_with(1.25, |c| {
            let mut all = Layout::new(c, 380);
            all.advance(&doc, c, 0, Duration::MAX)?;
            Ok(all)
        })
        .unwrap();
        let mut split = gdi::measure_with(1.25, |c| Ok(Layout::new(c, 380))).unwrap();
        gdi::SCRIPT_CHECKS.set(0);
        while split.more.is_some() {
            let before = split.lines.len();
            gdi::measure_with(1.25, |c| split.advance(&doc, c, 0, Duration::ZERO)).unwrap();
            assert!(split.more.is_none() || split.lines.len() > before);
        }
        assert!(split.lines.len() > 24);
        assert_eq!(gdi::SCRIPT_CHECKS.get(), 3);
        assert_eq!(split.lines.len(), layout.lines.len());
        for (a, b) in split.lines.iter().zip(layout.lines) {
            assert_eq!((a.block, &a.text, a.top), (b.block, &b.text, b.top));
        }
    }

    #[test]
    fn yielding_in_a_paragraph_preserves_all_line_and_link_positions() {
        let base = url::Url::parse("https://example.org/").unwrap();
        let html = format!(
            "<main><h1>Teste</h1><p>{}</p>{}<ul><li>fim</li></ul></main>",
            "Um <a href='/a'>link longo para leitura</a> ⓘ e mais texto. ".repeat(160),
            "<p><a href='/b'>Olá</a> também.</p>".repeat(25)
        );
        let doc = crate::reader::document::html(&base, &html, &false.into()).unwrap();
        let (expected, mut split) = gdi::measure_with(1.5, |c| {
            let mut all = Layout::new(c, 470);
            all.advance(&doc, c, 0, Duration::MAX)?;
            let mut partial = Layout::new(c, 470);
            partial.advance(&doc, c, 640, Duration::ZERO)?;
            Ok((all, partial))
        })
        .unwrap();
        assert!(split.height >= 640 && split.lines.len() < expected.lines.len());
        assert!(split.more.is_some());
        assert!(!expected.links.is_empty());
        while split.more.is_some() {
            let before = split.lines.len();
            gdi::measure_with(1.5, |c| split.advance(&doc, c, 0, Duration::ZERO)).unwrap();
            assert!(split.more.is_none() || split.lines.len() > before);
        }
        assert_eq!(split.links, expected.links);
        assert_eq!(split.height, expected.height);
        assert_eq!(split.lines.len(), expected.lines.len());
        for (a, b) in split.lines.iter().zip(expected.lines) {
            assert_eq!(
                (a.block, &a.text, a.top, a.height),
                (b.block, &b.text, b.top, b.height)
            );
        }
    }

    #[test]
    fn pending_layout_pauses_when_hidden_and_resumes_at_the_requested_end() {
        let mut reader = crate::reader::Reader::default();
        reader.display(crate::reader::document::plain(
            &"linha de teste\n".repeat(1000),
        ));
        reader.show(19);
        gdi::measure_with(1., |c| {
            FRONT.with_borrow_mut(|f| {
                let scene = f.as_mut().unwrap();
                scene.layout = Layout::new(c, 650);
                scene
                    .layout
                    .advance(&scene.page.doc, c, 200, Duration::ZERO)?;
                scene.input(5, 35, 0);
                Ok(())
            })
        })
        .unwrap();
        assert!(deadline().is_some());
        bind(None, 0, 0);
        assert!(deadline().is_none());
        assert!(!advance());
        reader.show(19);
        assert!(deadline().is_some());
        for _ in 0..130 {
            if advance() {
                break;
            }
        }
        assert!(deadline().is_none());
        gdi::measure_with(1., |c| {
            FRONT.with_borrow_mut(|f| {
                let scene = f.as_mut().unwrap();
                scene.draw(c, 710, 120, 620)?;
                assert!(!scene.layout.failed);
                assert!(scene.page.scroll.get() > 10000);
                assert_eq!(scene.page.scroll.get(), scene.layout.max_scroll());
                Ok(())
            })
        })
        .unwrap();
        bind(None, 0, 0);
    }

    #[test]
    fn wrapping_preserves_supplementary_scalars_and_progress() {
        let text: Vec<_> = "um par 🌐fim".encode_utf16().collect();
        assert_eq!(wrap(&text, 5), 2);
        assert_eq!(wrap(&text[7..], 1), 2);
        for n in 0..=text.len() {
            let pos = wrap(&text, n);
            assert!(pos > 0);
            assert!(String::from_utf16(&text[..pos]).is_ok());
            assert!(String::from_utf16(&text[pos..]).is_ok());
        }
    }
}
