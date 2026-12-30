//! The shell and WebView2 callbacks run on the same STA. No worker, URL log or remote lookup.
use crate::{
    Result,
    native::{self, Choice},
};
use std::cell::Cell;
use url::{Host, Url};

const HTTPS: u8 = 1;
const SECURE_FILES: u8 = 2;
const PROGRAMS: u8 = 4;
const DISGUISED: u8 = 8;
const DEFAULT: u8 = SECURE_FILES | DISGUISED;
#[cfg(any(test, not(feature = "dev-mcp")))]
const ALL: u8 = HTTPS | SECURE_FILES | PROGRAMS | DISGUISED;
thread_local! {
    static POLICY: Cell<u8> = const { Cell::new(DEFAULT) };
}

#[cfg(any(test, not(feature = "dev-mcp")))]
mod prefs {
    use super::*;
    use std::{
        fs,
        io::{ErrorKind, Read},
        path::Path,
    };
    const FILE: &str = "security-v1.bin";

    pub(super) fn read(dir: &Path) -> Result<u8> {
        let file = match fs::File::open(dir.join(FILE)) {
            Err(e) if e.kind() == ErrorKind::NotFound => return Ok(DEFAULT),
            other => other?,
        };
        let mut data = Vec::new();
        file.take(4097).read_to_end(&mut data)?;
        if !data.is_empty()
            && data.len() <= 4096
            && let [b'V', b'S', 1, flags] = crate::session::protect(&mut data, false)?[..]
            && flags & !ALL == 0
        {
            return Ok(flags);
        }
        Err("Preferências inválidas.".into())
    }

    pub(super) fn save(dir: &Path, flags: u8) -> Result<()> {
        fs::create_dir_all(dir)?;
        crate::session::save_encrypted(&dir.join(FILE), &mut [b'V', b'S', 1, flags])
    }
}

#[cfg(not(feature = "dev-mcp"))]
pub fn initialize(dir: &std::path::Path) {
    POLICY.set(prefs::read(dir).unwrap_or_else(|_| {
        native::error("VectraSecurity não conseguiu ler as preferências. Ativamos todas as proteções nesta janela. Confira as Configurações.");
        ALL
    }));
}

pub fn configure() -> Result<()> {
    let settings = [
        (
            HTTPS,
            "Somente HTTPS",
            "Bloquear páginas HTTP, exceto neste PC",
        ),
        (
            SECURE_FILES,
            "Exigir HTTPS para baixar",
            "Bloquear downloads HTTP, exceto neste PC",
        ),
        (
            PROGRAMS,
            "Bloquear programas e scripts",
            "Inclui instaladores, como .exe e .msi",
        ),
        (
            DISGUISED,
            "Bloquear nomes disfarçados",
            "Exemplo de risco • foto.jpg.exe",
        ),
    ];
    loop {
        let flags = POLICY.get();
        let mut menu = vec![Choice::heading(
            "VectraSecurity",
            if cfg!(feature = "dev-mcp") {
                "Teste local • só nesta sessão"
            } else {
                "Proteção local • vale para novos acessos"
            },
        )];
        for (bit, title, hint) in settings {
            menu.push(Choice::new(title, hint).detail().checked(flags & bit != 0));
        }
        menu.push(Choice::new("Restaurar padrão", "").divider());
        menu.push(Choice::new("Pronto", ""));
        let next = match native::choices(&menu)? {
            n if (2..2 + settings.len()).contains(&n) => flags ^ settings[n - 2].0,
            n if n == 2 + settings.len() => DEFAULT,
            _ => return Ok(()),
        };
        #[cfg(not(feature = "dev-mcp"))]
        prefs::save(&crate::storage()?, next)?;
        POLICY.set(next);
    }
}

pub fn insecure(url: &Url) -> bool {
    url.scheme() == "http"
        && !match url.host() {
            Some(Host::Domain(host)) => matches!(host, "localhost" | "localhost."),
            Some(Host::Ipv4(ip)) => ip.is_loopback(),
            Some(Host::Ipv6(ip)) => ip.is_loopback(),
            None => false,
        }
}

pub fn allows_page(url: &Url) -> bool {
    POLICY.get() & HTTPS == 0 || !insecure(url)
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum FileKind {
    Ordinary,
    Program,
    Disguised,
}

fn invisible_mark(c: char) -> bool {
    matches!(
        c,
        '\u{ad}' | '\u{034f}' | '\u{200b}'..='\u{200d}' | '\u{2060}'..='\u{2064}'
            | '\u{fe00}'..='\u{fe0f}' | '\u{feff}' | '\u{e0100}'..='\u{e01ef}'
    )
}

pub fn classify(name: &str) -> FileKind {
    let name = name.trim_end_matches([' ', '.']);
    let Some((stem, ext)) = name.rsplit_once('.') else {
        return FileKind::Ordinary;
    };
    const CODE: &[&str] = &[
        "exe",
        "com",
        "bat",
        "cmd",
        "msi",
        "msix",
        "msixbundle",
        "appx",
        "appxbundle",
        "appinstaller",
        "msp",
        "mst",
        "scr",
        "pif",
        "ps1",
        "psm1",
        "psd1",
        "vbs",
        "vbe",
        "js",
        "jse",
        "wsf",
        "wsh",
        "hta",
        "cpl",
        "reg",
        "jar",
        "dll",
        "lnk",
        "url",
        "scf",
        "chm",
        "inf",
        "sct",
        "xll",
        "ocx",
        "msc",
        "gadget",
        "iso",
        "vhd",
        "vhdx",
        "ws",
        "vba",
        "xlam",
        "ppam",
        "docm",
        "xlsm",
        "pptm",
        "dotm",
        "application",
        "diagcab",
        "settingcontent-ms",
        "library-ms",
        "search-ms",
        "searchconnector-ms",
        "wsc",
        "xbap",
        "vsto",
        "xltm",
        "potm",
        "ppsm",
        "xla",
        "pyw",
        "py",
        "psc1",
        "ps1xml",
    ];
    if !CODE.iter().any(|s| s.eq_ignore_ascii_case(ext)) {
        return FileKind::Ordinary;
    }
    // Explicit embeddings, overrides and isolates can reorder the displayed
    // suffix. Ordinary RTL letters do not imply an attempt to disguise a file.
    if stem.contains(|c| matches!(c, '\u{061c}' | '\u{200e}' | '\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}')) {
        return FileKind::Disguised;
    }
    const DECOYS: &[&str] = &[
        "pdf", "txt", "rtf", "doc", "docx", "xls", "xlsx", "csv", "ppt", "pptx", "jpg", "jpeg",
        "png", "gif", "bmp", "webp", "svg", "mp3", "mp4", "wav", "avi", "mkv", "zip", "rar", "7z",
        "html", "htm", "odt", "ods", "epub", "heic", "avif", "webm", "mov", "flac", "tar", "gz",
    ];
    // Treat Unicode compatibility forms of '.' as separators only in the
    // apparent name. The actual Windows extension still requires ASCII '.'.
    if stem
        .split(['.', '\u{2024}', '\u{fe52}', '\u{ff0e}'])
        .skip(1)
        .any(|part| {
            if part.is_ascii() {
                let part = part.trim();
                return DECOYS.iter().any(|s| s.eq_ignore_ascii_case(part));
            }
            // Only normalize the apparent extension for detection. The
            // destination and the actual filename remain untouched.
            let part = part.trim_matches(|c: char| c.is_whitespace() || invisible_mark(c));
            let mut normalized = [0u8; 8];
            let mut len = 0;
            for c in part.chars() {
                if invisible_mark(c) {
                    continue;
                }
                if len == normalized.len() {
                    return false;
                }
                if ('\u{ff01}'..='\u{ff5e}').contains(&c) {
                    normalized[len] = (c as u32 - 0xfee0) as u8;
                    len += 1;
                    continue;
                }
                if !c.is_ascii() {
                    return false;
                }
                normalized[len] = c as u8;
                len += 1;
            }
            DECOYS
                .iter()
                .any(|s| s.as_bytes().eq_ignore_ascii_case(&normalized[..len]))
        })
    {
        FileKind::Disguised
    } else {
        FileKind::Program
    }
}

fn reason(flags: u8, http: bool, kind: FileKind) -> Option<&'static str> {
    if http && flags & SECURE_FILES != 0 {
        Some("VectraSecurity • download sem HTTPS")
    } else if kind == FileKind::Disguised && flags & DISGUISED != 0 {
        Some("VectraSecurity • extensão disfarçada")
    } else if kind != FileKind::Ordinary && flags & PROGRAMS != 0 {
        Some("VectraSecurity • programas bloqueados")
    } else {
        None
    }
}

pub fn blocked(http: bool, kind: FileKind) -> Option<&'static str> {
    reason(POLICY.get(), http, kind)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn https_only_applies_to_links_even_when_filters_are_paused() {
        let page = crate::shields::Page::default();
        assert!(page.start("https://example.org/ok".into(), false));
        page.toggle();
        let original = POLICY.replace(HTTPS);
        let remote = page.start("http://example.org/redirect".into(), false);
        let local = page.start("http://localhost:8080/test".into(), false);
        let private = page.start("http://localhost:8080/test".into(), true);
        POLICY.set(original);
        assert!(!remote && local && !private);
        assert!(page.start("http://example.org/ok".into(), false));
    }

    #[test]
    fn only_local_http_is_exempt() {
        for name in [
            "http://localhost:8000",
            "http://LOCALHOST.:8080/",
            "http://127.0.0.1",
            "http://127.42.0.1/",
            "http://[::1]/",
            "https://example.org",
        ] {
            assert!(!insecure(&Url::parse(name).unwrap()));
        }
        for name in [
            "http://localhost.example.org",
            "http://localhost../",
            "http://192.168.0.1",
            "http://127.0.0.1.evil.test",
        ] {
            assert!(insecure(&Url::parse(name).unwrap()), "{name}");
        }
    }

    #[test]
    fn document_decoys_and_program_policy_are_independent() {
        for name in [
            "recibo.Ｐｄｆ.application",
            "imagem.jpg.PYW",
            "a\u{200f}.xltm",
            "nota.pdf.search-ms",
        ] {
            assert!(reason(DISGUISED, false, classify(name)).is_some());
        }
        assert!(reason(DISGUISED, false, classify("projeto.py")).is_none());
        assert!(reason(PROGRAMS, false, classify("projeto.py")).is_some());
        assert!(reason(PROGRAMS, false, classify("projeto.py.txt")).is_none());
    }

    #[test]
    fn explicit_direction_controls_cannot_hide_a_program() {
        for name in [
            "foto\u{202e}gpj.exe",
            "nota\u{202d}fdp.SCR",
            "doc\u{2067}txt.js",
        ] {
            let kind = classify(name);
            assert_eq!(kind, FileKind::Disguised, "{name:?}");
            assert!(reason(DEFAULT, false, kind).is_some());
            assert!(reason(PROGRAMS, false, kind).is_some());
            assert!(reason(0, false, kind).is_none());
        }
        assert_eq!(classify("تطبيق-1.0.exe"), FileKind::Program);
        assert_eq!(classify("דוח.pdf"), FileKind::Ordinary);
    }

    #[test]
    fn invisible_formatting_cannot_split_a_decoy_extension() {
        for mark in [
            '\u{200b}', '\u{200c}', '\u{200d}', '\u{2060}', '\u{feff}', '\u{ad}',
        ] {
            assert_eq!(
                classify(&format!("recibo.p{mark}df.EXE")),
                FileKind::Disguised
            );
            assert_eq!(classify(&format!("an{mark}o.2026.msi")), FileKind::Program);
        }
        assert_eq!(classify("fatura.pdf.exe. "), FileKind::Disguised);
        assert_eq!(classify("relatorio.pdf"), FileKind::Ordinary);
    }
    #[test]
    fn apparent_extensions_ignore_invisible_marks_and_outer_padding_only() {
        for name in [
            "nota.p\u{034f}df.EXE",
            "imagem.ｊｐｇ\u{fe0f}.cmd",
            "foto.\u{e0100} png \u{200b}.msi",
            "recibo.pdf\u{a0}\u{2060}.scr",
        ] {
            assert_eq!(classify(name), FileKind::Disguised, "{name:?}");
            assert!(reason(DEFAULT, false, classify(name)).is_some());
        }
        assert_eq!(classify("guia.p df.exe"), FileKind::Program);
        assert_eq!(classify("kit.☀\u{fe0f}.exe"), FileKind::Program);
        assert_eq!(classify("nota.pdf.e\u{034f}xe"), FileKind::Ordinary);
    }

    #[test]
    fn compatibility_dots_only_count_in_decoys() {
        for dot in ['\u{2024}', '\u{fe52}', '\u{ff0e}'] {
            let decoy = format!("fatura{dot}PdF.exe");
            assert_eq!(classify(&decoy), FileKind::Disguised, "{decoy:?}");
            assert_eq!(classify(&format!("fatura.pdf{dot}exe")), FileKind::Ordinary);
            assert_eq!(classify(&format!("app{dot}1.2.msi")), FileKind::Program);
        }
    }
    #[test]
    fn policy_handles_installers_decoys_and_independent_switches() {
        for name in [
            "fatura.PdF.ExE",
            "foto.jpg   .CMD",
            "video.mp4.2026.Js",
            "doc.docx.LNK",
        ] {
            assert_eq!(classify(name), FileKind::Disguised);
            assert!(reason(DEFAULT, false, classify(name)).is_some());
            assert!(reason(0, false, classify(name)).is_none());
        }
        for name in ["VectraHorizon-1.7.1-x64.msi", "tool.exe", "a.PS1"] {
            assert_eq!(classify(name), FileKind::Program);
            assert!(reason(DEFAULT, false, classify(name)).is_none());
            assert!(reason(PROGRAMS, false, classify(name)).is_some());
        }
        assert!(reason(DEFAULT, true, classify("a.pdf")).is_some());
        assert!(reason(ALL, false, classify("doc.final.pdf")).is_none());
        assert!(reason(HTTPS, true, classify("a.pdf")).is_none());
    }
    #[test]
    fn encrypted_settings_round_trip_and_reject_corruption() -> Result<()> {
        let dir = std::env::temp_dir().join(format!(
            "vh-security-{:032x}",
            u128::from(windows::core::GUID::new()?)
        ));
        assert_eq!(prefs::read(&dir)?, DEFAULT);
        prefs::save(&dir, ALL)?;
        assert_eq!(prefs::read(&dir)?, ALL);
        prefs::save(&dir, 0)?;
        assert_eq!(prefs::read(&dir)?, 0);
        let file = dir.join("security-v1.bin");
        std::fs::write(&file, b"bad")?;
        assert!(prefs::read(&dir).is_err());
        std::fs::write(&file, [0u8; 4097])?;
        assert!(prefs::read(&dir).is_err());
        std::fs::remove_file(file)?;
        std::fs::remove_dir(dir)?;
        Ok(())
    }
}
