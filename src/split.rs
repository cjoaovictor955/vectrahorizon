//! Two existing controllers share the client area. Pane identity travels with
//! the tab when the strip is reordered. No duplicate navigation or history.
use crate::{
    Browser, Panel, Result, Tab,
    native::{Choice, ChoicePage, Pick},
};
use wry::Rect;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Side {
    Left,
    Right,
}

impl Side {
    fn bounds(self, viewport: Rect, wide: Option<Side>) -> Rect {
        // Shell::viewport always returns physical pixels, including after a DPI change.
        let mut p = viewport.position.to_physical::<i32>(1.);
        let mut size = viewport.size.to_physical::<u32>(1.);
        let left = match wide {
            Some(Side::Left) => size.width - size.width / 3,
            Some(Side::Right) => size.width / 3,
            None => size.width / 2,
        };
        if self == Side::Right {
            p.x += left as i32;
            size.width -= left;
        } else {
            size.width = left;
        }
        Rect {
            position: p.into(),
            size: size.into(),
        }
    }
}

impl Tab {
    pub(super) fn can_pair(&self) -> bool {
        !self.private
            && !self.vpn.active()
            && !self.home()
            && !self.interrupted
            && self.view.is_some()
            && self.reader.is_none()
            && !self.awaiting_rules
            && !self.awaiting_profile
    }
    pub(super) fn place(&mut self, viewport: Rect, wide: Option<Side>) -> Result<()> {
        let rect = self
            .pane
            .map_or(viewport, |side| side.bounds(viewport, wide));
        if self.bounds != Some(rect)
            && let Some(view) = &self.view
        {
            view.set_bounds(rect)?;
            self.bounds = Some(rect);
        }
        Ok(())
    }
}
impl Browser {
    pub(super) fn peer(&self) -> Option<usize> {
        let side = self.current().pane?;
        self.tabs
            .iter()
            .position(|t| t.pane.is_some_and(|s| s != side))
    }

    pub(super) fn end_split(&mut self) {
        self.wide_pane = None;
        let at = self.start.elapsed();
        for (i, tab) in self.tabs.iter_mut().enumerate() {
            if tab.pane.take().is_some() && i != self.active {
                tab.begin_idle(at);
            }
        }
    }

    pub(super) fn validate_panes(&mut self) -> Option<usize> {
        self.current().pane?;
        if let Some(peer) = self.peer()
            && self.current().can_pair()
            && self.tabs[peer].can_pair()
            && self.site.is_none()
        {
            return Some(peer);
        }
        self.end_split();
        None
    }

    pub(super) fn focus_pane(&mut self, id: u64) -> Result<()> {
        if let Some(i) = self.peer()
            && self.tabs[i].id == id
            && self.tabs[i].visible
            && self.panel == Panel::Page
            && !self.shell.locked()
        {
            self.foreground(i)?;
            self.render(true, false)?;
        }
        Ok(())
    }

    pub(super) fn toggle_split(&mut self, i: usize) -> Result<()> {
        if self.site.is_some()
            || self.shell.locked()
            || self.panel != Panel::Page
            || self.current().private
            || !self.tabs[i].can_pair()
        {
            return Ok(());
        }
        if self.tabs[i].pane.is_some() {
            self.end_split();
            return self.render(false, true);
        }
        let other = if i != self.active && self.current().can_pair() {
            self.active
        } else {
            let indices: Vec<_> = self
                .tabs
                .iter()
                .enumerate()
                .filter(|(j, t)| *j != i && t.can_pair())
                .map(|(j, _)| j)
                .collect();
            if indices.is_empty() {
                return Err("Abra dois sites em abas comuns para dividir a tela.".into());
            }
            let mut offset = 0;
            loop {
                let page = ChoicePage::new(offset, indices.len());
                let mut rows = vec![Choice::heading(
                    "Dividir tela",
                    "Escolha outra página já aberta.",
                )];
                for &j in &indices[page.range.clone()] {
                    let tab = &self.tabs[j];
                    let origin = url::Url::parse(&tab.url)?.origin().ascii_serialization();
                    rows.push(Choice::new(&tab.title, &origin).detail());
                }
                match page.show(
                    &mut rows,
                    2,
                    || Choice::new("Mais abas", "").divider(),
                    "Voltar",
                )? {
                    Pick::Item(n) => break indices[n],
                    Pick::Move(start) => offset = start,
                    Pick::Other(_) => return Ok(()),
                }
            }
        };
        self.start_split(other, i)
    }

    pub(super) fn start_split(&mut self, left: usize, right: usize) -> Result<()> {
        if left == right || !self.tabs[left].can_pair() || !self.tabs[right].can_pair() {
            return Ok(());
        }
        self.end_split();
        self.stop_game()?;
        self.tabs[left].wake()?;
        self.tabs[right].wake()?;
        crate::tabs::expand(&mut self.tabs, left);
        self.foreground(right)?;
        self.tabs[left].pane = Some(Side::Left);
        self.tabs[right].pane = Some(Side::Right);
        if let Err(e) = self.render(true, true) {
            self.end_split();
            self.render(true, true)?;
            return Err(e);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tao::dpi::{PhysicalPosition, PhysicalSize};
    #[test]
    fn panes_cover_odd_viewports_without_overlap() {
        for width in [641, 1024, 1575, 2560] {
            let r = Rect {
                position: PhysicalPosition::new(0, 91).into(),
                size: PhysicalSize::new(width, 700).into(),
            };
            for wide in [None, Some(Side::Left), Some(Side::Right)] {
                let l = Side::Left.bounds(r, wide);
                let right = Side::Right.bounds(r, wide);
                let x = l.size.to_physical::<u32>(1.).width;
                assert_eq!(right.position, PhysicalPosition::new(x as i32, 91).into());
                assert_eq!(right.size, PhysicalSize::new(width - x, 700).into());
            }
        }
    }
}
