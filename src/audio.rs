//! Native WebView2 mute/solo and opt-in, per-origin media gain. No PCM capture.
use crate::{
    Browser, Result, Tab, address,
    native::{Choice, choices},
    web,
};
use url::{Origin, Url};

const LEVELS: [u16; 11] = [0, 25, 50, 75, 100, 125, 150, 200, 300, 400, 500];

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum Mix {
    #[default]
    Normal,
    Solo,
    Quiet,
}

impl Mix {
    fn for_tab(owner: Option<u64>, t: &Tab) -> Self {
        match owner {
            Some(id) if !t.private && id == t.id => Self::Solo,
            Some(_) if !t.private => Self::Quiet,
            _ => Self::Normal,
        }
    }
    pub(super) fn silent(self, muted: bool) -> bool {
        match self {
            Self::Normal => muted,
            Self::Solo => false,
            Self::Quiet => true,
        }
    }
}

pub(super) fn for_new_view(private: bool, tabs: &[Tab]) -> Mix {
    if !private && tabs.iter().any(|t| t.mix == Mix::Solo) {
        Mix::Quiet
    } else {
        Mix::Normal
    }
}

impl Tab {
    pub(super) fn sound_controls(&self) -> bool {
        self.view.is_some() && !self.interrupted && self.reader.is_none() && !self.home()
    }

    pub(super) fn reset_volume_for(&mut self, url: &str) {
        if let Some(origin) = &self.volume_origin
            && !Url::parse(url).is_ok_and(|next| next.origin() == *origin)
        {
            self.volume = 100;
            self.volume_origin = None;
        }
    }

    fn volume_ready(&self) -> bool {
        !self.private
            && self.sound_controls()
            && self.page.has_document()
            && !self.loading
            && !self.page.navigation.busy()
    }

    fn send_volume(&self, origin: &Origin, percent: u16) -> Result<()> {
        let view = self.view.as_ref().ok_or("Aba sem áudio.")?;
        let live = view.url()?;
        if !address::allowed(&live) || Url::parse(&live)?.origin() != *origin {
            return Err("O site mudou. Abra o volume da aba novamente.".into());
        }
        // ExecuteScript is asynchronous. Recheck the origin in the document
        // too, and never include the path, query or fragment in the script.
        let script = include_str!("audio/volume.js");
        let site = serde_json::to_string(&origin.ascii_serialization())?;
        view.evaluate_script(&format!("{script}({site}, {percent})"))?;
        Ok(())
    }
}

// Silence others first. Keep manual preferences and commit only after
// every controller accepted the route. Hidden private audio stays isolated.
fn route(
    tabs: &mut [Tab],
    owner: Option<u64>,
    mut set: impl FnMut(&Tab, bool) -> Result<()>,
) -> Result<()> {
    let mut changed: Vec<usize> = Vec::new();
    for quiet in [true, false] {
        for (i, tab) in tabs.iter().enumerate() {
            if tab.private
                || tab.interrupted
                || tab.mix.silent(tab.muted) == quiet
                || Mix::for_tab(owner, tab).silent(tab.muted) != quiet
            {
                continue;
            }
            if let Err(e) = set(tab, quiet) {
                let mut failed = false;
                for j in changed.into_iter().rev() {
                    let old = &tabs[j];
                    failed |= set(old, old.mix.silent(old.muted)).is_err();
                }
                return if failed {
                    Err("Falha ao restaurar o áudio. Confira as abas antes de continuar.".into())
                } else {
                    Err(e)
                };
            }
            changed.push(i);
        }
    }
    for tab in tabs {
        tab.mix = Mix::for_tab(owner, tab);
    }
    Ok(())
}

impl Browser {
    pub(super) fn choose_volume(&mut self, index: usize) -> Result<()> {
        let tab = self.tabs.get(index).ok_or("Aba inválida.")?;
        if self.shell.locked() || self.current().private || tab.private {
            return Ok(());
        }
        if !tab.volume_ready() {
            return Err("Aguarde o carregamento do site para ajustar o volume.".into());
        }
        let mut items = vec![Choice::heading(
            "Volume da aba",
            "Áudio e vídeo compatíveis deste site",
        )];
        for level in LEVELS {
            let hint = match level {
                0 => "Sem som",
                100 => "Original",
                125.. => "Amplificar",
                _ => "",
            };
            items.push(
                Choice::new(&format!("{level}%"), hint)
                    .volume_meter(level)
                    .checked(level == tab.volume),
            );
        }
        let Some(&percent) = choices(&items)?.checked_sub(2).and_then(|n| LEVELS.get(n)) else {
            return Ok(());
        };
        if percent > 100
            && percent > tab.volume
            && choices(&[
                Choice::heading(
                    "O som pode ficar muito alto",
                    "Reduza o volume dos fones antes de continuar.",
                ),
                Choice::new("Cancelar", ""),
                Choice::new(
                    &format!("Amplificar para {percent}%"),
                    "Pode haver distorção",
                )
                .detail(),
            ])? != 3
        {
            return Ok(());
        }
        self.set_volume(index, percent)
    }

    pub(super) fn set_volume(&mut self, index: usize, percent: u16) -> Result<()> {
        if percent > 500 {
            return Err("O volume deve estar entre 0% e 500%.".into());
        }
        if self.shell.locked() || self.current().private {
            return Ok(());
        }
        let tab = self.tabs.get_mut(index).ok_or("Aba inválida.")?;
        if !tab.volume_ready() || tab.volume == percent {
            return Ok(());
        }
        let origin = Url::parse(&tab.url)?.origin();
        tab.wake()?;
        tab.send_volume(&origin, percent)?;
        tab.volume = percent;
        tab.volume_origin = (percent != 100).then_some(origin);
        self.render(false, false)
    }

    pub(super) fn apply_volume(&self, index: usize) -> Result<()> {
        let tab = self.tabs.get(index).ok_or("Aba inválida.")?;
        if let Some(origin) = &tab.volume_origin
            && tab.volume != 100
            && tab.volume_ready()
            && Url::parse(&tab.url)?.origin() == *origin
        {
            tab.send_volume(origin, tab.volume)?;
        }
        Ok(())
    }

    pub(super) fn route_audio(&mut self, owner: Option<u64>) -> Result<()> {
        route(&mut self.tabs, owner, |tab, silent| {
            if let Some(view) = &tab.view {
                web::mute(view, silent)?;
            }
            Ok(())
        })
    }
    pub(super) fn end_solo_if_owner(&mut self, index: usize) -> Result<()> {
        if self.tabs[index].mix == Mix::Solo {
            self.route_audio(None)?;
        }
        Ok(())
    }
    pub(super) fn toggle_solo(&mut self, index: usize) -> Result<()> {
        let tab = &self.tabs[index];
        if tab.private || !tab.sound_controls() || self.shell.locked() {
            return Ok(());
        }
        let owner = (tab.mix != Mix::Solo).then_some(tab.id);
        if owner.is_some() {
            self.tabs[index].wake()?;
        }
        self.route_audio(owner)?;
        self.render(false, false)
    }
    pub(super) fn toggle_sound(&mut self, index: usize) -> Result<()> {
        let tab = &self.tabs[index];
        if !tab.sound_controls() || self.shell.locked() || (tab.private && !tab.visible) {
            return Ok(());
        }
        if tab.mix == Mix::Quiet {
            self.route_audio(None)?;
            return self.render(false, false);
        }
        let muted = tab.mix == Mix::Solo || !tab.muted;
        self.end_solo_if_owner(index)?;
        let tab = &mut self.tabs[index];
        web::mute(tab.view.as_ref().ok_or("Aba sem áudio.")?, muted)?;
        tab.muted = muted;
        self.render(false, false)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn volume_follows_only_the_origin_that_opted_in() {
        for destination in [
            "http://example.org/",
            "https://example.org:444/",
            "https://www.example.org/",
            "https://example.org.evil.invalid/",
            "about:blank",
            "",
        ] {
            let mut tab = Tab::new(1, 0, false);
            assert_eq!(tab.volume, 100);
            assert!(tab.volume_origin.is_none());
            tab.volume = 500;
            tab.volume_origin = Some(Url::parse("https://example.org/start").unwrap().origin());
            tab.reset_volume_for("https://EXAMPLE.org:443/next?q=1#part");
            assert_eq!(tab.volume, 500);
            tab.reset_volume_for(destination);
            assert_eq!(tab.volume, 100);
            assert!(tab.volume_origin.is_none());
        }
    }
    #[test]
    fn focus_is_reversible_and_never_touches_private_sound() {
        let mut tabs = [
            Tab::new(1, 0, false),
            Tab::new(2, 0, false),
            Tab::new(3, 0, true),
        ];
        tabs[1].muted = true;
        let mut calls = vec![];
        for owner in [Some(2), Some(1), None] {
            route(&mut tabs, owner, |t, on| {
                calls.push((t.id, on));
                Ok(())
            })
            .unwrap();
            assert_eq!(tabs[2].mix, Mix::Normal);
            assert_eq!(for_new_view(false, &tabs) == Mix::Quiet, owner.is_some());
            assert_eq!(for_new_view(true, &tabs), Mix::Normal);
        }
        assert_eq!(calls, [(1, true), (2, false), (2, true), (1, false)]);
        assert!(tabs[1].muted);
    }
    #[test]
    fn failed_transfer_undoes_applied_changes_in_reverse_order() {
        let mut tabs = [
            Tab::new(1, 0, false),
            Tab::new(2, 0, false),
            Tab::new(3, 0, false),
        ];
        tabs[2].muted = true;
        let mut calls = vec![];
        assert!(
            route(&mut tabs, Some(3), |t, on| {
                calls.push((t.id, on));
                if t.id == 3 {
                    return Err("falha simulada".into());
                }
                Ok(())
            })
            .is_err()
        );
        assert_eq!(
            calls,
            [(1, true), (2, true), (3, false), (2, false), (1, false)]
        );
        assert!(tabs.iter().all(|t| t.mix == Mix::Normal));
    }
}
