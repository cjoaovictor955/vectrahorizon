//! Keep favorites off the hot path. Read the encrypted list only on a user action.
use crate::{
    Browser, Result, address,
    native::{Choice, ChoicePage, Pick, choices},
    session,
};
use std::{
    fs::File,
    io::{ErrorKind, Read},
    path::{Path, PathBuf},
};

type Items = Vec<(String, String)>;
const MAX: usize = 512;
const LIMIT: u64 = 4 << 20;

fn path(b: &Browser) -> Result<PathBuf> {
    Ok(b.ctx
        .data_directory()
        .ok_or("Perfil indisponível.")?
        .join("favorites-v1.bin"))
}

fn title(s: &str) -> String {
    s.chars()
        .filter(|c| !c.is_control() && !matches!(c,'\u{202a}'..='\u{202e}'|'\u{2066}'..='\u{2069}'))
        .take(100)
        .collect()
}

fn read(path: &Path) -> Result<Items> {
    let file = match File::open(path) {
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(vec![]),
        f => f?,
    };
    let mut bytes = Vec::new();
    file.take(LIMIT + 1).read_to_end(&mut bytes)?;
    if bytes.is_empty() || bytes.len() as u64 > LIMIT {
        return Err("Arquivo de favoritos inválido.".into());
    }
    let entries: Items = serde_json::from_slice(&session::protect(&mut bytes, false)?)?;
    if entries.len() > MAX
        || entries
            .iter()
            .any(|(name, url)| title(name) != *name || address::dropped(url, false).is_none())
    {
        return Err("Não foi possível ler seus favoritos.".into());
    }
    Ok(entries)
}

fn store(path: &Path, entries: &Items) -> Result<()> {
    let mut data = serde_json::to_vec(entries)?;
    if entries.len() > MAX || data.len() as u64 > LIMIT - 8192 {
        return Err("Remova um favorito para liberar espaço.".into());
    }
    std::fs::create_dir_all(path.parent().ok_or("Perfil indisponível.")?)?;
    session::save_encrypted(path, &mut data)
}

fn remember(b: &Browser, i: usize) -> Result<(bool, url::Url)> {
    if b.current().private {
        return Err("Use uma aba comum para salvar favoritos.".into());
    }
    let t = b.tabs.get(i).ok_or("Aba inválida.")?;
    let url = t
        .saved_link()
        .ok_or("Abra uma página antes de salvar o favorito.")?;
    let file = path(b)?;
    let mut items = read(&file)?;
    if items.iter().any(|(_, u)| u == url.as_str()) {
        return Ok((false, url));
    }
    items.insert(0, (title(&t.title), url.to_string()));
    store(&file, &items)?;
    Ok((true, url))
}
pub(super) fn add(b: &mut Browser) -> Result<()> {
    if b.current().home() {
        return browse(b);
    }
    add_tab(b, b.active)
}

pub(super) fn add_tab(b: &mut Browser, i: usize) -> Result<()> {
    #[cfg(feature = "dev-mcp")]
    if b.ai {
        return Ok(());
    }
    let (saved, url) = remember(b, i)?;
    #[cfg(feature = "dev-mcp")]
    if b.testing {
        return Ok(());
    }
    if choices(&[
        Choice::heading(
            if saved {
                "Salvo nos favoritos"
            } else {
                "Já está nos favoritos"
            },
            url.host_str().unwrap_or(""),
        )
        .bookmark(),
        Choice::new("Pronto", ""),
        Choice::new("Ver favoritos", "Ctrl+Shift+O"),
    ])? == 3
    {
        browse(b)?
    }
    Ok(())
}

pub(super) fn browse(b: &mut Browser) -> Result<()> {
    let file = path(b)?;
    let mut items = read(&file)?;
    let mut offset: usize = 0;
    loop {
        let mut rows = vec![Choice::heading("Favoritos", "Ctrl+D salva a página atual").bookmark()];
        if items.is_empty() {
            rows.push(Choice::new("Você ainda não salvou nenhum site", ""));
            choices(&rows)?;
            return Ok(());
        }
        let page = ChoicePage::new(offset, items.len());
        for (name, url) in &items[page.range.clone()] {
            let u = url::Url::parse(url)?;
            rows.push(
                Choice::new(
                    if name.is_empty() { url } else { name },
                    u.host_str().unwrap_or(url),
                )
                .detail(),
            );
        }
        let i = match page.show(
            &mut rows,
            2,
            || Choice::new("Mais favoritos", "").divider(),
            "Voltar à lista anterior",
        )? {
            Pick::Item(index) => index,
            Pick::Move(start) => {
                offset = start;
                continue;
            }
            Pick::Other(_) => return Ok(()),
        };
        let (name, url) = &items[i];
        let action = choices(&[
            Choice::heading(name, url),
            Choice::new("Abrir nesta aba", ""),
            Choice::new("Abrir em nova aba", ""),
            Choice::new("Remover dos favoritos", "").divider(),
            Choice::new("Voltar", ""),
        ])?;
        let target = address::dropped(url, false).ok_or("Endereço inválido.")?;
        match action {
            2 => {
                crate::google::check(&target)?;
                return b.open_destination(target);
            }
            3 => return b.open_link(target, false),
            4 => {
                if read(&file)? != items {
                    return Err("A lista mudou. Abra os favoritos novamente.".into());
                }
                items.remove(i);
                store(&file, &items)?;
            }
            0 => return Ok(()),
            _ => {}
        }
    }
}

#[cfg(feature = "dev-mcp")]
pub(super) fn verify_background(b: &mut Browser, index: usize) -> Result<()> {
    let file = path(b)?;
    let expected = b.tabs[index]
        .queued
        .as_ref()
        .ok_or("Aba em espera ausente.")?
        .clone();
    let before = read(&file)?;
    b.tab_action(index, 97)?;
    if read(&file)?
        .first()
        .is_none_or(|(_, u)| u != expected.as_str())
    {
        return Err("O favorito não corresponde à aba em espera.".into());
    }
    store(&file, &before)
}

#[cfg(feature = "dev-mcp")]
pub(super) fn verify(b: &Browser) -> Result<bool> {
    let file = path(b)?;
    let url = &b.current().url;
    let ok = remember(b, b.active)?.0
        && !remember(b, b.active)?.0
        && read(&file)?.first().is_some_and(|(_, s)| s == url)
        && !std::fs::read(&file)?
            .windows(url.len())
            .any(|w| w == url.as_bytes());
    store(&file, &vec![])?;
    Ok(ok && read(&file)?.is_empty())
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn background_link_uses_queued_or_parked_url_and_filters_unsafe_state() -> Result<()> {
        let mut t = crate::Tab::new(1, 0, false);
        let url = url::Url::parse("https://example.org/work")?;
        t.queued = Some(url.clone());
        assert_eq!(t.saved_link().as_ref(), Some(&url));
        t.parked = t.queued.take();
        assert_eq!(t.saved_link().as_ref(), Some(&url));
        t.private = true;
        assert!(t.saved_link().is_none());
        t.private = false;
        t.loading = true;
        assert!(t.saved_link().is_none());
        t.loading = false;
        t.parked = Some(url::Url::parse("https://user:pass@example.org/")?);
        assert!(t.saved_link().is_none());
        Ok(())
    }
    #[test]
    fn rejects_a_non_web_favorite_and_preserves_the_file() -> Result<()> {
        let file = std::env::temp_dir().join(format!(
            "vh-fav-{:032x}",
            u128::from(windows::core::GUID::new()?)
        ));
        store(&file, &vec![("Bad".into(), "file:///c:/temp".into())])?;
        assert!(read(&file).is_err());
        std::fs::remove_file(file)?;
        assert_eq!(title("Teste\u{202e}!\0"), "Teste!");
        Ok(())
    }
}
