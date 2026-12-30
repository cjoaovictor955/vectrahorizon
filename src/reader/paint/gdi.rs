//! The DC is borrowed from the shell for one synchronous paint on the STA.
//! GDI measures and rasterizes glyphs, never interprets network markup.
use super::super::document::Style;
use windows::{
    Win32::{
        Foundation::{COLORREF, RECT, S_FALSE, SIZE},
        Globalization::{SIC_COMPLEX, ScriptIsComplex},
        Graphics::Gdi::*,
    },
    core::{PCWSTR, w},
};

pub(super) type Draw<T = ()> = Result<T, ()>;

#[cfg(test)]
thread_local! {
    pub(super) static SCRIPT_CHECKS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

fn color(rgb: u32) -> COLORREF {
    COLORREF(rgb.swap_bytes() >> 8)
}

pub(super) struct Canvas {
    dc: HDC,
    saved: i32,
    fonts: [HFONT; 12],
    base: usize,
    selected: Option<usize>,
    pub scale: f32,
}

// Cambria lacks many enclosed letters, arrows and pictographs. Select the
// Windows symbol face for these BMP blocks during both layout and drawing.
// Adjacent surrogate units always stay in the same run.
fn symbol(unit: u16) -> bool {
    matches!(unit, 0x2190..=0x21ff | 0x2460..=0x24ff | 0x25a0..=0x27bf)
}

fn runs(text: &[u16]) -> impl Iterator<Item = &[u16]> {
    text.chunk_by(|a, b| symbol(*a) == symbol(*b))
}

fn prefix(text: &[u16], max_units: usize) -> &[u16] {
    let n = text.len().min(max_units);
    if n > 0 && text.get(n).is_some_and(|v| (0xdc00..=0xdfff).contains(v)) {
        &text[..n - 1]
    } else {
        &text[..n]
    }
}

// Reuse up to 16 KiB across a document. A slice never ends inside a
// supplementary character. The caller advances monotonically in one block.
pub(super) struct LineFitter<'a> {
    text: &'a [u16],
    widths: &'a mut Vec<i32>,
    start: usize,
    pub(super) direct: bool,
}

impl<'a> LineFitter<'a> {
    pub fn new(text: &'a [u16], widths: &'a mut Vec<i32>, resume_direct: Option<bool>) -> Self {
        widths.clear();
        Self {
            text,
            widths,
            start: 0,
            direct: resume_direct.unwrap_or_else(|| Self::needs_direct_measurement(text)),
        }
    }

    // Contextual shaping can change advances when a line starts inside a
    // string. Only reuse offsets for runs Windows classifies as simple.
    fn needs_direct_measurement(text: &[u16]) -> bool {
        if text.len() < 96 {
            return true;
        }
        #[cfg(test)]
        SCRIPT_CHECKS.set(SCRIPT_CHECKS.get() + 1);
        // SAFETY: text is a valid UTF-16 block bounded to 384 Ki units.
        unsafe { ScriptIsComplex(text, SIC_COMPLEX) != S_FALSE }
    }

    pub fn fit(&mut self, c: &mut Canvas, pos: usize, width: i32) -> Draw<usize> {
        let rem = &self.text[pos..];
        let line = prefix(rem, 512);
        if !self.direct && pos + line.len() > self.start + self.widths.len() {
            self.start = pos;
            self.direct = !c.extents(prefix(rem, 4096), self.widths)?;
        }
        if self.direct {
            let first = prefix(rem, 128);
            let fit = c.fit(first, width)?;
            return if fit == first.len() && line.len() > first.len() {
                c.fit(line, width)
            } else {
                Ok(fit)
            };
        }
        let at = pos - self.start;
        let left = at.checked_sub(1).map_or(0, |i| self.widths[i]);
        Ok(self.widths[at..at + line.len()].partition_point(|&x| x <= left + width))
    }
}

struct MemoryDc(HDC);
impl Drop for MemoryDc {
    fn drop(&mut self) {
        // SAFETY: the canvas has been dropped before its private memory DC.
        unsafe {
            let _ = DeleteDC(self.0);
        }
    }
}

pub(super) fn measure_with<T>(scale: f32, f: impl FnOnce(&mut Canvas) -> Draw<T>) -> Draw<T> {
    // SAFETY: no HWND. Only font metrics are read, no pixel buffer needed.
    let dc = MemoryDc(unsafe { CreateCompatibleDC(None) });
    // SAFETY: the closure borrows this DC exclusively for the call.
    let mut canvas = unsafe { Canvas::borrow(dc.0, scale, 1, 0, 1) }?;
    f(&mut canvas)
}

impl Canvas {
    /// # Safety
    /// The host must keep this DC exclusively available until Canvas is dropped.
    pub unsafe fn borrow(dc: HDC, scale: f32, width: i32, top: i32, height: i32) -> Draw<Self> {
        if dc.is_invalid()
            || !(0.5..=8.0).contains(&scale)
            || !(1..=65536).contains(&width)
            || !(1..=65536).contains(&height)
            || !(0..height).contains(&top)
        {
            return Err(());
        }
        // SAFETY: caller lends a valid, non-shared DC and clipping is restored on Drop.
        unsafe {
            let saved = SaveDC(dc);
            if saved == 0 {
                return Err(());
            }
            let c = Self {
                dc,
                saved,
                fonts: [HFONT::default(); 12],
                base: 4,
                selected: None,
                scale,
            };
            if IntersectClipRect(dc, 0, top, width, height).0 == 0
                || SetBkMode(dc, TRANSPARENT) == 0
            {
                return Err(());
            }
            Ok(c)
        }
    }
    pub fn px(&self, dip: i32) -> i32 {
        (dip as f32 * self.scale).round() as i32
    }

    pub fn visible(&self, width: i32, top: i32, bottom: i32) -> bool {
        let area = RECT {
            left: 0,
            top,
            right: width,
            bottom,
        };
        // SAFETY: borrow() saved this DC and selected the clip for this draw.
        unsafe { RectVisible(self.dc, &area).as_bool() }
    }

    pub fn font(&mut self, style: Style) -> Draw {
        self.base = match style {
            Style::Heading => 0,
            Style::Subhead => 1,
            Style::Code => 2,
            Style::Quote => 3,
            Style::Body | Style::Item => 4,
        };
        self.choose(false)
    }
    pub fn caption(&mut self) -> Draw {
        self.base = 5;
        self.choose(false)
    }
    fn choose(&mut self, symbols: bool) -> Draw {
        let index = self.base + if symbols { 6 } else { 0 };
        if self.selected == Some(index) {
            return Ok(());
        }
        let (size, weight, face) = match self.base {
            0 => (31, FW_BOLD, w!("Segoe UI")),
            1 => (23, FW_BOLD, w!("Segoe UI")),
            2 => (16, FW_NORMAL, w!("Consolas")),
            3 | 4 => (19, FW_NORMAL, w!("Cambria")),
            _ => (13, FW_NORMAL, w!("Segoe UI")),
        };
        let height = -self.px(size);
        let font = &mut self.fonts[index];
        // SAFETY: face names are static constants; handles are owned by this paint.
        unsafe {
            if font.is_invalid() {
                *font = CreateFontW(
                    height,
                    0,
                    0,
                    0,
                    weight.0 as i32,
                    u32::from(index == 3),
                    0,
                    0,
                    DEFAULT_CHARSET,
                    OUT_DEFAULT_PRECIS,
                    CLIP_DEFAULT_PRECIS,
                    CLEARTYPE_QUALITY,
                    DEFAULT_PITCH.0.into(),
                    if symbols { w!("Segoe UI Symbol") } else { face },
                );
            }
            if font.is_invalid() || SelectObject(self.dc, (*font).into()).is_invalid() {
                return Err(());
            }
            self.selected = Some(index);
        }
        Ok(())
    }
    // Partial extents share one GDI call for many lines. If a driver gives
    // us incomplete or nonmonotone offsets, measure each line directly.
    fn extents(&mut self, text: &[u16], advances: &mut Vec<i32>) -> Draw<bool> {
        advances.clear();
        advances.resize(text.len(), 0);
        let mut offset = 0;
        let mut base = 0;
        // Avoid switching fonts for every glyph in alternating symbol runs.
        // Each entry is local to one style, scale and bounded chunk.
        let mut singles = [(0u16, -1i32); 128];
        for run in runs(text) {
            let unit = run[0];
            if run.len() == 1 {
                let pair = &mut singles[usize::from(unit) % 128];
                if pair.0 != unit || pair.1 < 0 {
                    self.choose(symbol(unit))?;
                    *pair = (unit, self.run_width(run)?);
                }
                base += pair.1;
                advances[offset] = base;
                offset += 1;
                continue;
            }
            self.choose(symbol(unit))?;
            let mut n = 0;
            let mut size = SIZE::default();
            let len = i32::try_from(run.len()).map_err(|_| ())?;
            let out = &mut advances[offset..offset + run.len()];
            // SAFETY: the input has exactly len UTF-16 units. GDI has
            // space for len i32 advances, even if fewer characters fit.
            let ok = unsafe {
                GetTextExtentExPointW(
                    self.dc,
                    PCWSTR(run.as_ptr()),
                    len,
                    i32::MAX,
                    Some(&mut n),
                    Some(out.as_mut_ptr()),
                    &mut size,
                )
            };
            if !ok.as_bool() || n != len || out.last() != Some(&size.cx) {
                return Ok(false);
            }
            for x in out {
                *x += base;
            }
            base += size.cx;
            offset += run.len();
        }
        Ok(advances.is_sorted())
    }
    pub fn fit(&mut self, text: &[u16], mut width: i32) -> Draw<usize> {
        let mut fit = 0;
        for run in runs(text) {
            self.choose(symbol(run[0]))?;
            let (count, extent) = self.fit_run(run, width)?;
            fit += count;
            if count != run.len() || extent >= width {
                break;
            }
            width -= extent;
        }
        Ok(fit)
    }
    fn fit_run(&self, text: &[u16], width: i32) -> Draw<(usize, i32)> {
        let mut n = 0;
        let mut size = SIZE::default();
        let len = i32::try_from(text.len()).map_err(|_| ())?;
        // SAFETY: PCWSTR has an explicit count in UTF-16 units. GDI only
        // writes to the two initialized stack outputs (no advance array).
        unsafe {
            GetTextExtentExPointW(
                self.dc,
                PCWSTR(text.as_ptr()),
                len,
                width,
                Some(&mut n),
                None,
                &mut size,
            )
        }
        .as_bool()
        .then_some((n.clamp(0, len) as usize, size.cx))
        .ok_or(())
    }
    pub fn measure(&mut self, text: &[u16]) -> Draw<i32> {
        runs(text).try_fold(0, |width, run| {
            self.choose(symbol(run[0]))?;
            Ok(width + self.run_width(run)?)
        })
    }
    fn run_width(&self, text: &[u16]) -> Draw<i32> {
        let mut size = SIZE::default();
        // SAFETY: the slice length is bounded by one line of the document.
        unsafe { GetTextExtentPoint32W(self.dc, text, &mut size) }
            .as_bool()
            .then_some(size.cx)
            .ok_or(())
    }
    pub fn text(&mut self, mut x: i32, y: i32, text: &[u16], rgb: u32) -> Draw {
        if text.is_empty() {
            return Ok(());
        }
        // SAFETY: the DC remains borrowed until the end of the paint.
        if unsafe { SetTextColor(self.dc, color(rgb)) }.0 == u32::MAX {
            return Err(());
        }
        let mut parts = runs(text).peekable();
        while let Some(run) = parts.next() {
            self.choose(symbol(run[0]))?;
            // SAFETY: text is a bounded UTF-16 slice alive through TextOut.
            if !unsafe { TextOutW(self.dc, x, y, run) }.as_bool() {
                return Err(());
            }
            if parts.peek().is_some() {
                x += self.run_width(run)?;
            }
        }
        Ok(())
    }
    pub fn fill(&self, x: i32, y: i32, w: i32, h: i32, rgb: u32) -> Draw {
        let r = RECT {
            left: x,
            top: y,
            right: x + w,
            bottom: y + h,
        };
        // SAFETY: the DC brush belongs to Windows. SaveDC isolates its color.
        unsafe {
            let brush = HBRUSH(GetStockObject(DC_BRUSH).0);
            if brush.is_invalid()
                || SetDCBrushColor(self.dc, color(rgb)).0 == u32::MAX
                || FillRect(self.dc, &r, brush) == 0
            {
                return Err(());
            }
        }
        Ok(())
    }
}
impl Drop for Canvas {
    fn drop(&mut self) {
        // SAFETY: restore the original selected font before releasing our own.
        unsafe {
            let _ = RestoreDC(self.dc, self.saved);
            for &font in &self.fonts {
                if !font.is_invalid() {
                    let _ = DeleteObject(font.into());
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn symbol_font_has_the_glyph_and_wrap_agrees_with_link_measurement() {
        // SAFETY: a memory-only DC owned by this test, no visible window.
        let dc = MemoryDc(unsafe { CreateCompatibleDC(None) });
        // SAFETY: dc outlives the exclusively borrowed canvas.
        let mut c = unsafe { Canvas::borrow(dc.0, 1., 600, 0, 400) }.unwrap();
        c.font(Style::Body).unwrap();
        let info = [0x24d8];
        let width = c.measure(&info).unwrap();
        let mut glyph = 0;
        // SAFETY: one UTF-16 unit, one glyph index, current selected font.
        let n = unsafe {
            GetGlyphIndicesW(
                dc.0,
                PCWSTR(info.as_ptr()),
                1,
                &mut glyph,
                GGI_MARK_NONEXISTING_GLYPHS,
            )
        };
        assert_eq!(n, 1);
        assert_ne!(glyph, 0xffff);
        let a = c.measure(&[65]).unwrap();
        let b = c.measure(&[66]).unwrap();
        let line = [65, 0x24d8, 66];
        assert_eq!(c.measure(&line), Ok(a + width + b));
        assert_eq!(c.fit(&line, a + width - 1), Ok(1));
        assert_eq!(c.fit(&line, a + width), Ok(2));
        assert_eq!(c.fit(&line, a + width + b), Ok(3));
        let utf16 = "Ⓐ🦀ⓘ".encode_utf16().collect::<Vec<_>>();
        assert_eq!(runs(&utf16).map(<[_]>::len).collect::<Vec<_>>(), [1, 2, 1]);
    }

    #[test]
    fn paragraph_advances_preserve_line_breaks_across_widths_and_contextual_scripts() {
        // SAFETY: memory-only DC with one canvas at a time, dropped last.
        let dc = MemoryDc(unsafe { CreateCompatibleDC(None) });
        let mut widths = Vec::new();
        for (scale, width) in [
            (1., 561),
            (1., 744),
            (1.25, 633),
            (1.5, 1116),
            (2., 803),
            (2., 1488),
        ] {
            // SAFETY: the canvas is the only user of the DC in this scope.
            let mut c = unsafe { Canvas::borrow(dc.0, scale, 2000, 0, 1300) }.unwrap();
            c.font(Style::Code).unwrap();
            for (text, repeats) in [
                (
                    "ação, café e links ⓘ com símbolos → texto comum em português ",
                    108,
                ),
                ("Bⓘ", 2049),
                (
                    "یہ ایک نمائشی متن ہے سلام! مرحبا بالعالم مرحبا بالعالم جميل جدا العربية！",
                    16,
                ),
                (
                    "Foi lá ⓘ Δ € 🦀 100% WiFi Việt Nam βήτα แภาษา ギリシャ𐌀 ω ⚿ . ",
                    26,
                ),
                ("👩🏽‍💻🦀❤️🌕 Á🏩東京🗼👋😃🇧🇷ói! 🙂", 18),
                ("a\u{301} e\u{308} ffi e\u{301}a\u{305}⚡︎🇧🇷 vô e ß ", 12),
            ] {
                let units: Vec<_> = text.repeat(repeats).encode_utf16().collect();
                let mut fit = LineFitter::new(&units, &mut widths, None);
                let mut pos = 0;
                while pos < units.len() {
                    let rem = &units[pos..];
                    let first = prefix(rem, 128);
                    let mut expected = c.fit(first, width).unwrap();
                    if expected == first.len() && expected < rem.len() {
                        expected = c.fit(prefix(rem, 512), width).unwrap();
                    }
                    let end = super::super::wrap(rem, expected);
                    let n = fit.fit(&mut c, pos, width).unwrap();
                    assert_eq!(super::super::wrap(rem, n), end, "{text} @ {pos}, {width}px");
                    pos += end;
                }
                assert!(widths.len() <= 4096);
            }
        }
        let units: Vec<_> = format!("{}🦀", "a".repeat(4095)).encode_utf16().collect();
        assert_eq!(prefix(&units, 4096).len(), 4095);
    }
}
