//! A site app is one ordinary, protected tab and a Windows shortcut.
//! Persist the HTTPS origin only. Titles, paths, queries and fragments are
//! page-controlled and may include credentials or personal data.
use crate::{Browser, Panel, Result, google};
use std::{
    env, fs,
    os::windows::ffi::OsStrExt,
    path::{Path, PathBuf},
};
use url::Url;
use windows::{
    Win32::{
        Storage::FileSystem::MoveFileW,
        System::Com::{CLSCTX_INPROC_SERVER, CoCreateInstance, IPersistFile},
        UI::Shell::{IShellLinkW, ShellLink},
    },
    core::{GUID, HSTRING, Interface},
};

const INVALID: &str = "Use um site HTTPS com domínio público, sem credenciais.";
const UNAVAILABLE: &str = "A instalação exige um site completo aberto em uma aba comum.";

#[derive(Debug, PartialEq)]
pub(super) struct Site {
    pub(super) origin: String,
    name: String,
}
impl Site {
    fn from_page(raw: &str) -> Result<Self> {
        let url = Url::parse(raw).map_err(|_| INVALID)?;
        let host = url.domain().ok_or(INVALID)?;
        if url.scheme() != "https"
            || !url.username().is_empty()
            || url.password().is_some()
            || !crate::dns::valid_host(host)
            || host.len() > 120
            || url.port() == Some(0)
        {
            return Err(INVALID.into());
        }
        google::check(&url)?;
        let name = match url.port() {
            Some(port) => format!("{host} ({port})"),
            None => host.to_string(),
        };
        let origin = url.origin().ascii_serialization();
        Ok(Self { origin, name })
    }

    pub(super) fn from_argument(value: &str) -> Result<Self> {
        let site = Self::from_page(value)?;
        if site.origin != value {
            return Err("O atalho aceita apenas uma origem HTTPS canônica.".into());
        }
        Ok(site)
    }

    fn matches(&self, url: &str) -> bool {
        url.strip_prefix(&self.origin)
            .is_some_and(|rest| rest.starts_with('/'))
    }

    fn args(&self) -> String {
        // Only canonical ASCII host labels, punctuation from https://, and
        // optionally a numeric port. No shell, page-provided switches or paths.
        format!("--app {}", self.origin)
    }

    fn save(&self, folder: &Path) -> Result<PathBuf> {
        let exe = env::current_exe()?;
        let dest = folder.join(format!("Vectra · {}.lnk", self.name));
        if dest.try_exists()? {
            return Err("Já existe um atalho para este site. O arquivo foi preservado.".into());
        }
        let staging = folder.join(format!(".vh-{:032x}", GUID::new()?.to_u128()));
        let tmp = staging.join("site.lnk");
        if [&dest, &tmp, &exe]
            .iter()
            .any(|p| p.as_os_str().encode_wide().count() >= 260)
        {
            return Err("Caminho longo demais para um atalho do Windows.".into());
        }
        fs::create_dir(&staging)?;
        let saved = (|| -> Result<()> {
            // SAFETY: invoked on WebView2's initialized UI STA. All strings
            // outlive their calls. MoveFileW never replaces an existing link.
            unsafe {
                let link: IShellLinkW = CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER)?;
                let path = HSTRING::from(exe.as_path());
                link.SetPath(&path)?;
                link.SetArguments(&HSTRING::from(self.args()))?;
                link.SetWorkingDirectory(&HSTRING::from(
                    exe.parent().ok_or("Pasta do navegador ausente.")?,
                ))?;
                link.SetIconLocation(&path, 0)?;
                link.SetDescription(&HSTRING::from(&self.origin))?;
                let file: IPersistFile = link.cast()?;
                let from = HSTRING::from(tmp.as_path());
                file.Save(&from, false)?;
                drop(file);
                drop(link);
                MoveFileW(&from, &HSTRING::from(dest.as_path()))?;
            }
            Ok(())
        })();
        if saved.is_err() && tmp.try_exists()? {
            fs::remove_file(&tmp)?;
        }
        fs::remove_dir(&staging)?;
        saved?;
        Ok(dest)
    }
}

#[cfg(not(feature = "dev-mcp"))]
pub(super) fn startup() -> Result<Option<Site>> {
    let mut args = env::args_os().skip(1);
    if args.next().as_deref() != Some(std::ffi::OsStr::new("--app")) {
        return Ok(None);
    }
    let arg = args.next().ok_or(INVALID)?;
    if args.next().is_some() {
        return Err(INVALID.into());
    }
    Ok(Some(Site::from_argument(arg.to_str().ok_or(INVALID)?)?))
}

impl Browser {
    pub(super) fn launch_site(&mut self, site: Site) -> Result<()> {
        let url = Url::parse(&site.origin)?;
        self.window.set_title(&format!(
            "{} · VectraHorizon v{}",
            site.name,
            env!("CARGO_PKG_VERSION")
        ));
        self.site = Some(site);
        if let Err(err) = self.navigate_site(url) {
            self.expand_site();
            return Err(err);
        }
        Ok(())
    }
    pub(super) fn expand_site(&mut self) {
        if self.site.take().is_some() {
            self.window
                .set_title(concat!("VectraHorizon v", env!("CARGO_PKG_VERSION")));
        }
    }
    pub(super) fn check_site_origin(&mut self) {
        if let Some(site) = &self.site
            && (self.tabs.len() != 1 || !site.matches(&self.current().url))
        {
            self.expand_site();
        }
    }
    fn install_target(&self) -> Result<Site> {
        let tab = self.current();
        if self.panel != Panel::Page
            || self.shell.locked()
            || self.site.is_some()
            || tab.private
            || tab.loading
            || tab.reader.is_some()
            || tab.view.is_none()
            || !tab.page.has_document()
        {
            return Err(UNAVAILABLE.into());
        }
        Site::from_page(&tab.url)
    }

    #[cfg(not(feature = "dev-mcp"))]
    pub(super) fn install_site(&self) -> Result<()> {
        use std::{ffi::OsString, os::windows::ffi::OsStringExt};
        use tao::platform::windows::WindowExtWindows;
        use windows::{
            Win32::{
                Foundation::HWND,
                System::Com::CoTaskMemFree,
                UI::{
                    Shell::{FOLDERID_Programs, KF_FLAG_DEFAULT, SHGetKnownFolderPath},
                    WindowsAndMessaging::{
                        IDYES, MB_DEFBUTTON2, MB_ICONINFORMATION, MB_OK, MB_YESNO, MessageBoxW,
                    },
                },
            },
            core::w,
        };
        let site = self.install_target()?;
        let message = format!(
            "Criar um aplicativo para {}?\n\nO atalho no menu Iniciar abre apenas a página inicial em uma janela própria. O site usa o perfil comum e seus cookies.\n\nO atalho depende deste executável. Se você usa a versão portátil, mantenha o arquivo nesta pasta.",
            site.origin
        );
        let owner = Some(HWND(self.window.hwnd() as *mut _));
        // SAFETY: this method runs on the owning STA. The dialog borrows the
        // live HWND, and the shell-allocated string is copied before freeing it.
        let programs = unsafe {
            let choice = MessageBoxW(
                owner,
                &HSTRING::from(message),
                w!("Instalar como aplicativo"),
                MB_YESNO | MB_ICONINFORMATION | MB_DEFBUTTON2,
            );
            if choice.0 == 0 {
                return Err(windows::core::Error::from_thread().into());
            }
            if choice != IDYES {
                return Ok(());
            }
            let raw = SHGetKnownFolderPath(&FOLDERID_Programs, KF_FLAG_DEFAULT, None)?;
            let path = PathBuf::from(OsString::from_wide(raw.as_wide()));
            CoTaskMemFree(Some(raw.0.cast()));
            path
        };
        let folder = programs.join("VectraHorizon Sites");
        if !folder.try_exists()? {
            fs::create_dir(&folder)?;
        }
        // Never follow a junction or symlink substituted for the app directory.
        use std::os::windows::fs::MetadataExt;
        let meta = folder.symlink_metadata()?;
        if !meta.is_dir()
            || meta.file_attributes()
                & windows::Win32::Storage::FileSystem::FILE_ATTRIBUTE_REPARSE_POINT.0
                != 0
        {
            return Err(
                "A pasta de aplicativos precisa ser uma pasta local do menu Iniciar.".into(),
            );
        }
        site.save(&folder)?;
        // SAFETY: synchronous modal dialog, same live parent window.
        unsafe {
            MessageBoxW(
                owner,
                w!("Aplicativo criado em Iniciar → VectraHorizon Sites."),
                w!("VectraHorizon"),
                MB_OK | MB_ICONINFORMATION,
            )
        };
        Ok(())
    }

    #[cfg(feature = "dev-mcp")]
    pub(super) fn install_site(&self) -> Result<()> {
        self.install_target()?;
        Err("A versão de testes não cria atalhos no menu Iniciar.".into())
    }

    #[cfg(feature = "dev-mcp")]
    pub(super) fn check_shortcut(&self, folder: &Path) -> Result<()> {
        use windows::Win32::System::Com::STGM_READ;
        let site = Site::from_page("https://example.org/mail/me?key=private#draft")?;
        let path = site.save(folder)?;
        let data = fs::read(&path)?;
        if site.save(folder).is_ok() || data != fs::read(&path)? {
            return Err("Atalho existente modificado".into());
        }
        let mut args = [0u16; 512];
        let mut target = [0u16; 512];
        // SAFETY: initialized UI STA, caller-owned buffers and a local link
        // created in the unique self-test directory, never resolved or run.
        unsafe {
            let link: IShellLinkW = CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER)?;
            link.cast::<IPersistFile>()?
                .Load(&HSTRING::from(path.as_path()), STGM_READ)?;
            link.GetArguments(&mut args)?;
            link.GetPath(&mut target, std::ptr::null_mut(), 0)?;
        }
        fs::remove_file(path)?;
        let read = |s: &[u16]| {
            String::from_utf16(&s[..s.iter().position(|&ch| ch == 0).unwrap_or(s.len())])
        };
        if read(&args)? != "--app https://example.org"
            || Path::new(&read(&target)?) != env::current_exe()?
        {
            return Err("Destino ou argumentos incorretos no atalho.".into());
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn only_canonical_origins_make_it_to_the_command_line() {
        let site = Site::from_page("https://EXAMPLE.org:9443/private?a=b#foo").unwrap();
        assert_eq!(site.args(), "--app https://example.org:9443");
        assert_eq!(site.name, "example.org (9443)");
        assert_eq!(Site::from_argument(&site.origin).unwrap(), site);
        assert!(site.matches("https://example.org:9443/a"));
        assert!(!site.matches("https://example.org:94430/"));
        assert!(!site.matches("https://example.org/"));
        assert!(
            !Site::from_page("https://example.org")
                .unwrap()
                .matches("https://example.org.evil.org/")
        );
    }

    #[test]
    fn reject_untrusted_switches_local_or_blocked_targets() {
        for bad in [
            "http://example.org",
            "https://a@b.org",
            "https://localhost",
            "https://127.0.0.1",
            "https://example.org/?key=x",
            "https://example.org#secret",
            "https://example.org --foo",
            "https://example.org:443",
            "https://ad.doubleclick.net",
            "https://foo.local",
            "file:///a",
        ] {
            assert!(Site::from_argument(bad).is_err(), "{bad}");
        }
    }
}
