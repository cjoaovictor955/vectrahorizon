//! CapturePreview reads only the page under the toolbar. A fresh picture is
//! requested for each action, and the result is discarded after navigation.
use crate::{Browser, Msg, Panel, Result, downloads::destination, native::post};
use std::{ffi::c_void, io::Write, path::Path};
use webview2_com::{
    CapturePreviewCompletedHandler,
    Microsoft::Web::WebView2::Win32::COREWEBVIEW2_CAPTURE_PREVIEW_IMAGE_FORMAT_PNG,
};
use windows::{
    Win32::{
        Foundation::RECT,
        System::Com::{IStream, STATFLAG_NONAME, STATSTG, STREAM_SEEK_SET},
        UI::Shell::SHCreateMemStream,
    },
    core::Interface,
};
use wry::WebViewExtWindows;

unsafe extern "C" {
    fn vh_crop(input: *mut c_void, out: *mut c_void, test: i32, viewport: *const RECT) -> i32;
}
const FAILED: &str = "A captura não ficou disponível. Espere o site carregar e tente de novo.";
const MAX: usize = 64 << 20;
#[derive(Debug)]
pub(super) struct Reply {
    tab: u64,
    url: String,
    navigation: u32,
    viewport: RECT,
    frame: Option<Vec<u8>>,
}

fn usable(b: &Browser) -> bool {
    let t = b.current();
    b.panel == Panel::Page
        && !t.private
        && !b.shell.locked()
        && !t.loading
        && !t.interrupted
        && t.reader.is_none()
        && !t.page.navigation.busy()
        && t.page.has_document()
        && t.view.is_some()
}
fn dimensions(bytes: &[u8]) -> Option<(u32, u32)> {
    if !bytes.starts_with(b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR") {
        return None;
    }
    let w = u32::from_be_bytes(bytes.get(16..20)?.try_into().ok()?);
    let h = u32::from_be_bytes(bytes.get(20..24)?.try_into().ok()?);
    (w > 0 && h > 0 && w <= 16384 && h <= 16384 && w * h <= 32_000_000).then_some((w, h))
}
fn png(s: &IStream) -> Result<Vec<u8>> {
    let mut stat = STATSTG::default();
    // SAFETY: valid UI-thread stream, checked length, single read into an owned allocation.
    unsafe {
        s.Stat(&mut stat, STATFLAG_NONAME)?;
        let n = usize::try_from(stat.cbSize)?;
        if !(24..=MAX).contains(&n) {
            return Err(FAILED.into());
        }
        let mut data = vec![0; n];
        let mut count = 0;
        s.Seek(0, STREAM_SEEK_SET, None)?;
        s.Read(data.as_mut_ptr().cast(), n as u32, Some(&mut count))
            .ok()?;
        if count as usize != n || dimensions(&data).is_none() {
            return Err(FAILED.into());
        }
        Ok(data)
    }
}
pub(super) fn capture(b: &Browser, done: impl FnOnce(Option<Vec<u8>>) + 'static) -> Result<()> {
    if !usable(b) {
        return Err("Abra uma página em uma aba comum para capturar.".into());
    }
    let view = b.current().view.as_ref().ok_or(FAILED)?;
    // SAFETY: the callback retains its own reference to the in-memory PNG stream.
    unsafe {
        let stream = SHCreateMemStream(None).ok_or(FAILED)?;
        let saved = stream.clone();
        view.webview().CapturePreview(
            COREWEBVIEW2_CAPTURE_PREVIEW_IMAGE_FORMAT_PNG,
            &stream,
            &CapturePreviewCompletedHandler::create(Box::new(move |hr| {
                done(hr.ok().and_then(|_| png(&saved).ok()));
                Ok(())
            })),
        )?;
    }
    Ok(())
}
fn viewport(b: &Browser) -> Result<RECT> {
    let rect = b.current().view.as_ref().ok_or(FAILED)?.bounds()?;
    let pos = rect.position.to_physical::<i32>(1.);
    let size = rect.size.to_physical::<u32>(1.);
    Ok(RECT {
        left: pos.x,
        top: pos.y,
        right: pos.x.checked_add(size.width.try_into()?).ok_or(FAILED)?,
        bottom: pos.y.checked_add(size.height.try_into()?).ok_or(FAILED)?,
    })
}

fn crop_input(bytes: &[u8]) -> Result<IStream> {
    if bytes.len() > MAX || dimensions(bytes).is_none() {
        return Err(FAILED.into());
    }
    // SAFETY: the bounded slice fits in ULONG and SHCreateMemStream copies its contents.
    unsafe { SHCreateMemStream(Some(bytes)) }.ok_or_else(|| FAILED.into())
}

fn region(bytes: impl AsRef<[u8]>, test: i32, viewport: RECT) -> Result<Option<Vec<u8>>> {
    let input = crop_input(bytes.as_ref())?;
    // Keep only the stream while the user selects a region, without a second full PNG.
    drop(bytes);
    // SAFETY: both IStreams are live on this STA. Native code borrows them and the client rectangle only
    // until its modal crop dialog closes and returns a checked status.
    unsafe {
        let output = SHCreateMemStream(None).ok_or(FAILED)?;
        match vh_crop(input.as_raw(), output.as_raw(), test, &viewport) {
            0 => Ok(None),
            1 => {
                drop(input);
                Ok(Some(png(&output)?))
            }
            2 => Ok(Some(png(&input)?)), // original PNG, without re-encoding
            -2 => Err("A janela mudou de tamanho. Tente capturar novamente.".into()),
            -4 | -5 => Err("Não foi possível recortar a região selecionada.".into()),
            -8 => Err("Não foi possível converter o recorte em PNG.".into()),
            #[cfg(feature = "dev-mcp")]
            code if test != 0 => Err(format!("Seletor de captura {test}, retorno {code}").into()),
            _ => Err(FAILED.into()),
        }
    }
}
fn save(path: &Path, bytes: &[u8]) -> Result<()> {
    if !path
        .extension()
        .is_some_and(|e| e.eq_ignore_ascii_case("png"))
        || dimensions(bytes).is_none()
    {
        return Err("Escolha um nome que termine em .png.".into());
    }
    let stage = destination::Stage::new(path)?;
    let mut file = std::fs::File::create_new(&stage.file)?;
    file.write_all(bytes)?;
    file.sync_all()?;
    drop(file);
    stage.publish()?;
    Ok(())
}
pub(super) fn print(b: &Browser) -> Result<()> {
    use webview2_com::Microsoft::Web::WebView2::Win32::{
        COREWEBVIEW2_PRINT_DIALOG_KIND_BROWSER, ICoreWebView2_16,
    };
    if !usable(b) {
        return Err("Abra um site em uma aba comum para imprimir.".into());
    }
    // SAFETY: the live controller and the native print dialog share the UI STA.
    unsafe {
        b.current()
            .view
            .as_ref()
            .ok_or(FAILED)?
            .webview()
            .cast::<ICoreWebView2_16>()?
            .ShowPrintUI(COREWEBVIEW2_PRINT_DIALOG_KIND_BROWSER)?
    }
    Ok(())
}
pub(super) fn show(b: &mut Browser) -> Result<()> {
    if b.capturing.is_some() {
        return Ok(());
    }
    if !usable(b) {
        return Err("Abra um site completo em uma aba comum para capturar.".into());
    }
    let tab = b.current().id;
    let url = b.current().url.clone();
    let navigation = b.current().page.navigation_count();
    let viewport = viewport(b)?;
    capture(b, move |frame| {
        post(Msg::Snapshot(Box::new(Reply {
            tab,
            url,
            frame,
            navigation,
            viewport,
        })))
    })?;
    b.capturing = Some(tab);
    Ok(())
}
impl Reply {
    pub(super) fn apply(self, b: &mut Browser) -> Result<()> {
        if b.capturing != Some(self.tab) {
            return Ok(());
        }
        b.capturing = None;
        if !usable(b)
            || b.current().id != self.tab
            || b.current().url != self.url
            || b.current().page.navigation_count() != self.navigation
            || b.shell.state() != 0
        {
            return Ok(());
        }
        if viewport(b)? != self.viewport {
            return Err("A área do site mudou. Tente capturar novamente.".into());
        }
        let Some(data) = region(self.frame.ok_or(FAILED)?, 0, self.viewport)? else {
            return Ok(());
        };
        let name = format!(
            "Captura-{}.png",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)?
                .as_secs()
        );
        if let Some(mut path) = destination::choose(&b.window, &name)? {
            if path.extension().is_none() {
                path.set_extension("png");
            }
            save(&path, &data)?;
        }
        Ok(())
    }
}
#[cfg(feature = "dev-mcp")]
pub(super) fn verify(b: &Browser, bytes: &[u8], root: &Path) -> Result<bool> {
    let area = viewport(b)?;
    let (w, h) = dimensions(bytes).ok_or(FAILED)?;
    println!(
        "Captura local {w} × {h}, controlador {area:?}, janela {:?}",
        b.window.inner_size()
    );
    let file = root.join("captura-teste.png");
    let small = region(bytes, 1, area)?.ok_or("Seleção cancelada ao simular recorte.")?;
    if region(bytes, 2, area)?.as_deref() != Some(bytes) || region(bytes, 3, area)?.is_some() {
        return Ok(false);
    }
    save(&file, &small)?;
    let ok = dimensions(&std::fs::read(&file)?) == Some((32, 24)) && save(&file, bytes).is_err();
    std::fs::remove_file(file)?;
    Ok(ok)
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn crop_stream_preserves_original_bytes_independently_of_the_source() -> Result<()> {
        let header = b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR\0\0\0\x20\0\0\0\x18";
        let mut source = header.to_vec();
        let stream = crop_input(&source)?;
        source.fill(0);
        assert_eq!(png(&stream)?, header);
        Ok(())
    }

    #[test]
    fn reject_truncated_or_excessive_png() {
        assert_eq!(dimensions(b"PNG"), None);
        assert_eq!(
            dimensions(b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR\0\0\x40\0\0\0\x40\0"),
            None
        );
    }
}
