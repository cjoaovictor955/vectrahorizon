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

const TITLE_LIMIT: usize = 100;

fn title_char(c: char) -> bool {
    !c.is_control() && !matches!(c, '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
}

fn title(s: &str) -> String {
    s.chars()
        .filter(|&c| title_char(c))
        .take(TITLE_LIMIT)
        .collect()
}

fn valid_title(s: &str) -> bool {
    s.chars()
        .enumerate()
        .all(|(i, c)| i < TITLE_LIMIT && title_char(c))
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
            .any(|(name, url)| !valid_title(name) || address::dropped(url, false).is_none())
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

fn open_tab(tabs: &[crate::Tab], active: usize, url: &str) -> Option<usize> {
    tabs.get(active)?.public_address()?;
    // Selecting a queued or parked tab would start a navigation.
    tabs.iter().enumerate().find_map(|(index, tab)| {
        (index != active
            && tab.queued.is_none()
            && tab.parked.is_none()
            && tab.public_address() == Some(url)
            && tab.can_save_link())
        .then_some(index)
    })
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
        let existing = open_tab(&b.tabs, b.active, url);
        let mut actions = Vec::with_capacity(6);
        actions.push(Choice::heading(name, url));
        actions.push(Choice::new("Abrir nesta aba", ""));
        actions.push(Choice::new("Abrir em nova aba", ""));
        if let Some(index) = existing {
            actions.push(Choice::new(
                "Ir para a aba aberta",
                &format!("Aba {}", index + 1),
            ));
        }
        actions.push(Choice::new("Remover dos favoritos", "").divider());
        let remove = actions.len();
        actions.push(Choice::new("Voltar", ""));
        let action = choices(&actions)?;
        if let (4, Some(index)) = (action, existing) {
            return b.select(index);
        }
        match action {
            2 | 3 => {
                let target = address::dropped(url, false).ok_or("Endereço inválido.")?;
                if action == 3 {
                    return b.open_link(target, false);
                }
                crate::google::check(&target)?;
                return b.open_destination(target);
            }
            row if row == remove => {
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
    fn title_validation_matches_saved_unicode_and_rejects_truncation() {
        let full = "🦀".repeat(100);
        assert!(valid_title(&full));
        for invalid in [format!("{full}a"), "a\u{2069}b".into(), "a\rb".into()] {
            assert!(!valid_title(&invalid));
            assert!(valid_title(&title(&invalid)));
        }
    }

    #[test]
    fn switching_requires_another_public_tab_with_the_exact_favorite() {
        let url = "https://example.org/Guia?q=a#um";
        let mut tabs = [crate::Tab::new(1, 0, false), crate::Tab::new(2, 0, false)];
        for tab in &mut tabs {
            tab.url = url.into();
            tab.page.commit(url);
        }
        assert_eq!(open_tab(&tabs, 0, url), Some(1));
        assert_eq!(open_tab(&tabs, 1, url), Some(0));
        for different in ["/guia?q=a#um", "/Guia?q=b#um", "/Guia?q=a#dois"] {
            tabs[1].url = format!("https://example.org{different}");
            assert_eq!(open_tab(&tabs, 0, url), None);
        }
        tabs[1].url = url.into();
        tabs[1].vpn = crate::vpn::Route::Warp;
        assert_eq!(open_tab(&tabs, 0, url), None);
        assert_eq!(open_tab(&tabs, 1, url), None);
        tabs[1].vpn = crate::vpn::Route::Direct;
        tabs[1].private = true;
        assert_eq!(open_tab(&tabs, 0, url), None);
        assert_eq!(open_tab(&tabs, 1, url), None);
    }

    #[test]
    fn switching_never_starts_a_load_or_targets_an_unfinished_document() -> Result<()> {
        let url = "https://example.org/";
        let mut tabs = [crate::Tab::new(1, 0, false), crate::Tab::new(2, 0, false)];
        tabs[1].url = url.into();
        tabs[1].queued = Some(url::Url::parse(url)?);
        assert_eq!(open_tab(&tabs, 0, url), None);
        tabs[1].parked = tabs[1].queued.take();
        assert_eq!(open_tab(&tabs, 0, url), None);
        tabs[1].parked = None;
        assert_eq!(open_tab(&tabs, 0, url), None);
        tabs[1].page.commit(url);
        tabs[1].loading = true;
        assert_eq!(open_tab(&tabs, 0, url), None);
        tabs[1].loading = false;
        tabs[1].page.content_loading(true);
        assert_eq!(open_tab(&tabs, 0, url), None);
        Ok(())
    }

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
