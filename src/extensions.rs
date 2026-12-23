//! No extension directory scan on startup. The normal WebView2 profile owns installations.
use crate::{
    Browser, Msg, Panel, Result,
    native::{Choice, ChoicePage, Pick, choices, post},
};
use std::{
    fs,
    io::Read,
    path::{Path, PathBuf},
};
use tao::platform::windows::WindowExtWindows;
use webview2_com::{
    BrowserExtensionEnableCompletedHandler, BrowserExtensionRemoveCompletedHandler,
    Microsoft::Web::WebView2::Win32::*, ProfileAddBrowserExtensionCompletedHandler,
    ProfileGetBrowserExtensionsCompletedHandler, take_pwstr,
};
use windows::{
    Win32::{
        Foundation::{ERROR_CANCELLED, HWND},
        System::Com::{CLSCTX_INPROC_SERVER, CoCreateInstance},
        UI::{
            Shell::*,
            WindowsAndMessaging::{IDYES, MB_DEFBUTTON2, MB_ICONWARNING, MB_YESNO, MessageBoxW},
        },
    },
    core::{BOOL, HRESULT, HSTRING, Interface, PWSTR, w},
};
use wry::WebViewExtWindows;

#[derive(Debug)]
pub(super) struct Reply(u64, bool, Option<Vec<Item>>);
#[derive(Debug)]
pub(super) struct Item {
    pub id: String,
    pub name: String,
    pub enabled: bool,
}
pub(super) enum Op {
    List,
    Add(PathBuf),
    Enable(String, bool),
    Remove(String),
}
type Done = Box<dyn FnOnce(Option<Vec<Item>>)>;
fn profile(b: &Browser) -> Result<ICoreWebView2Profile7> {
    if b.current().private || b.shell.locked() {
        return Err("Use uma aba comum.".into());
    }
    let view = b
        .tabs
        .iter()
        .filter(|t| !t.private)
        .find_map(|t| t.view.as_ref())
        .ok_or("Abra um site em uma aba comum e escolha Extensões de novo.")?;
    // SAFETY: native profile queried on the owning UI STA.
    unsafe {
        view.webview()
            .cast::<ICoreWebView2_13>()?
            .Profile()?
            .cast()
            .map_err(|_| "Atualize o Microsoft Edge WebView2 para usar extensões.".into())
    }
}
fn names(list: &ICoreWebView2BrowserExtensionList) -> windows::core::Result<Vec<Item>> {
    let mut n = 0;
    let mut rows = vec![];
    // SAFETY: COM strings transfer ownership once to take_pwstr, never to the menu.
    unsafe {
        list.Count(&mut n)?;
        for i in 0..n {
            let ext = list.GetValueAtIndex(i)?;
            let mut s = PWSTR::null();
            ext.Id(&mut s)?;
            let id = take_pwstr(s);
            ext.Name(&mut s)?;
            let name = take_pwstr(s);
            let mut enabled = BOOL::default();
            ext.IsEnabled(&mut enabled)?;
            rows.push(Item {
                id,
                name: label(&name),
                enabled: enabled.as_bool(),
            });
        }
    }
    Ok(rows)
}

pub(super) fn run(b: &Browser, op: Op, done: Done) -> Result<()> {
    let p = profile(b)?;
    // SAFETY: WebView2 copies the path synchronously. All callbacks execute on the
    // same STA. Only owned strings and flags go through the Tao event loop.
    unsafe {
        if let Op::Add(path) = op {
            p.AddBrowserExtension(
                &HSTRING::from(path.as_os_str()),
                &ProfileAddBrowserExtensionCompletedHandler::create(Box::new(move |hr, ext| {
                    done(hr.ok().and(ext).map(|_| vec![]));
                    Ok(())
                })),
            )?;
        } else {
            p.GetBrowserExtensions(&ProfileGetBrowserExtensionsCompletedHandler::create(
                Box::new(move |hr, list| {
                    let Some((list, rows)) = hr
                        .ok()
                        .and(list)
                        .and_then(|l| names(&l).ok().map(|r| (l, r)))
                    else {
                        done(None);
                        return Ok(());
                    };
                    let (Op::Enable(id, _) | Op::Remove(id)) = &op else {
                        done(Some(rows));
                        return Ok(());
                    };
                    let Some(ext) = rows
                        .iter()
                        .position(|r| &r.id == id)
                        .and_then(|i| list.GetValueAtIndex(i as u32).ok())
                    else {
                        done(None);
                        return Ok(());
                    };
                    // Synchronous rejection must also complete the request.
                    let done = std::rc::Rc::new(std::cell::RefCell::new(Some(done)));
                    let callback = done.clone();
                    let finish = Box::new(move |hr: windows::core::Result<()>| {
                        if let Some(f) = callback.borrow_mut().take() {
                            f(hr.ok().map(|_| vec![]))
                        }
                        Ok(())
                    });
                    let changed = if let Op::Enable(_, on) = op {
                        ext.Enable(on, &BrowserExtensionEnableCompletedHandler::create(finish))
                    } else {
                        ext.Remove(&BrowserExtensionRemoveCompletedHandler::create(finish))
                    };
                    if changed.is_err()
                        && let Some(f) = done.borrow_mut().take()
                    {
                        f(None)
                    }
                    Ok(())
                }),
            ))?;
        }
    }
    Ok(())
}

fn label(raw: &str) -> String {
    raw.chars()
        .filter(|c| !c.is_control() && !matches!(c,'\u{202a}'..='\u{202e}'|'\u{2066}'..='\u{2069}'))
        .take(90)
        .collect()
}
pub(super) fn manifest(dir: &Path) -> Result<String> {
    use std::os::windows::fs::MetadataExt;
    if !matches!(dir.components().next(),Some(std::path::Component::Prefix(p)) if matches!(p.kind(),std::path::Prefix::Disk(_)))
        || !dir.is_absolute()
    {
        return Err("Escolha uma pasta do computador.".into());
    }
    let root = HSTRING::from(dir.ancestors().last().ok_or("Pasta inválida.")?.as_os_str());
    // SAFETY: a NUL-terminated absolute drive root. Accept removable or fixed local storage only.
    if !matches!(
        unsafe { windows::Win32::Storage::FileSystem::GetDriveTypeW(&root) },
        2 | 3
    ) {
        return Err("Escolha uma pasta local, fora da rede.".into());
    }
    let path = dir.join("manifest.json");
    for p in path.ancestors() {
        if fs::symlink_metadata(p)
            .map_err(|_| "Escolha a pasta que contém o arquivo manifest.json.")?
            .file_attributes()
            & 0x400
            != 0
        {
            return Err("Escolha uma pasta local sem atalhos.".into());
        }
    }
    let mut bytes = Vec::new();
    fs::File::open(path)?.take(524289).read_to_end(&mut bytes)?;
    if bytes.len() > 524288 {
        return Err("Arquivo de extensão muito grande.".into());
    }
    let v: serde_json::Value =
        serde_json::from_slice(&bytes).map_err(|_| "O arquivo da extensão está incompleto.")?;
    if v["manifest_version"] != 3 || v.get("update_url").is_some_and(|x| !x.is_string()) {
        return Err("Escolha uma extensão compatível com o Manifest V3.".into());
    }
    let name = label(v["name"].as_str().unwrap_or_default());
    if name.trim().is_empty() {
        return Err("Extensão sem nome.".into());
    }
    Ok(name)
}
fn pick(b: &Browser) -> Result<Option<PathBuf>> {
    // SAFETY: the modal dialog uses an owned HWND and the STA Shell allocator.
    unsafe {
        let dialog: IFileOpenDialog =
            CoCreateInstance(&FileOpenDialog, None, CLSCTX_INPROC_SERVER)?;
        dialog.SetOptions(
            FOS_PICKFOLDERS
                | FOS_FORCEFILESYSTEM
                | FOS_NOCHANGEDIR
                | FOS_PATHMUSTEXIST
                | FOS_DONTADDTORECENT
                | FOS_NODEREFERENCELINKS,
        )?;
        dialog.SetTitle(w!("Escolha a pasta da extensão descompactada"))?;
        let hwnd = Some(HWND(b.window.hwnd() as _));
        if let Err(e) = dialog.Show(hwnd) {
            if e.code() == HRESULT::from_win32(ERROR_CANCELLED.0) {
                return Ok(None);
            }
            return Err(e.into());
        }
        let folder = PathBuf::from(take_pwstr(
            dialog.GetResult()?.GetDisplayName(SIGDN_FILESYSPATH)?,
        ));
        let name = manifest(&folder)?;
        let text = HSTRING::from(format!(
            "Adicionar {name}?\n\nA extensão pode ler ou alterar os sites das abas comuns. Instale apenas se confiar no autor e na pasta. Mudanças nos arquivos podem mudar o que ela faz. Mantenha a pasta neste lugar.\n\n{}",
            folder.display()
        ));
        Ok((MessageBoxW(
            hwnd,
            &text,
            w!("Permitir extensão?"),
            MB_YESNO | MB_DEFBUTTON2 | MB_ICONWARNING,
        ) == IDYES)
            .then_some(folder))
    }
}
fn request(b: &Browser, op: Op) -> Result<()> {
    let tab = b.current().id;
    let listing = matches!(op, Op::List);
    run(
        b,
        op,
        Box::new(move |rows| post(Msg::Extensions(Reply(tab, listing, rows)))),
    )
}
pub(super) fn show(b: &Browser) -> Result<()> {
    request(b, Op::List)
}
impl Reply {
    pub(super) fn apply(self, b: &Browser) -> Result<()> {
        if b.current().id != self.0
            || b.current().private
            || b.panel != Panel::Page
            || b.shell.locked()
        {
            return Ok(());
        }
        let items = self.2.ok_or(
            "Não foi possível alterar ou carregar as extensões. Confira a pasta e a versão do WebView2.",
        )?;
        if !self.1 {
            return show(b);
        }
        let mut offset: usize = 0;
        loop {
            let page = ChoicePage::new(offset, items.len());
            let mut rows = vec![
                Choice::heading("Extensões", "Somente em abas comuns"),
                Choice::new("Adicionar da pasta", "Selecione a extensão descompactada").detail(),
            ];
            for item in &items[page.range.clone()] {
                rows.push(
                    Choice::new(
                        &item.name,
                        if item.enabled {
                            "Ativada"
                        } else {
                            "Desativada"
                        },
                    )
                    .checked(item.enabled),
                )
            }
            let ext = match page.show(&mut rows, 3, || Choice::new("Próximas", ""), "Anteriores")?
            {
                Pick::Item(index) => &items[index],
                Pick::Move(start) => {
                    offset = start;
                    continue;
                }
                Pick::Other(2) => {
                    if let Some(dir) = pick(b)? {
                        return request(b, Op::Add(dir));
                    }
                    return Ok(());
                }
                Pick::Other(_) => return Ok(()),
            };
            match choices(&[
                Choice::heading(&ext.name, "Recarregue as páginas após mudar"),
                Choice::new(if ext.enabled { "Desativar" } else { "Ativar" }, ""),
                Choice::new("Remover do navegador", "Mantém os arquivos da pasta").detail(),
                Choice::new("Voltar", ""),
            ])? {
                2 => return request(b, Op::Enable(ext.id.clone(), !ext.enabled)),
                3 => return request(b, Op::Remove(ext.id.clone())),
                0 => return Ok(()),
                _ => {}
            }
        }
    }
}
