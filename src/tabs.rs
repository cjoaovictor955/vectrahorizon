//! Reorder the existing tab owners. Moving a tab must never activate a view,
//! start a queued request or repurpose the ID used by asynchronous callbacks.
use crate::{Browser, Panel, Result, Tab};
use std::{ops::Range, rc::Rc};

#[derive(Clone, Debug)]
pub(super) struct Group {
    pub id: u8,
    pub name: String,
    pub color: u8,
    pub collapsed: bool,
}

impl Group {
    pub fn new(id: u8, name: &str, color: u8, collapsed: bool) -> Result<Rc<Self>> {
        let name = name.trim();
        if !(1..=128).contains(&id)
            || name.is_empty()
            || name.encode_utf16().count() > 32
            || name.chars().any(char::is_control)
            || color >= 6
        {
            return Err("Nome ou cor de grupo inválido.".into());
        }
        Ok(Rc::new(Self {
            id,
            name: name.into(),
            color,
            collapsed,
        }))
    }
}

fn group_id(tab: &Tab) -> Option<u8> {
    tab.group.as_ref().map(|g| g.id)
}

pub(super) fn block(tabs: &[Tab], at: usize) -> Range<usize> {
    let mut range = at..at + 1;
    let Some(group) = group_id(&tabs[at]) else {
        return range;
    };
    while range.start > 0 && group_id(&tabs[range.start - 1]) == Some(group) {
        range.start -= 1;
    }
    while range.end < tabs.len() && group_id(&tabs[range.end]) == Some(group) {
        range.end += 1;
    }
    range
}

fn assign(tabs: &mut [Tab], range: Range<usize>, group: Option<Rc<Group>>) {
    for t in &mut tabs[range] {
        t.group = group.clone();
    }
}

pub fn expand(tabs: &mut [Tab], at: usize) {
    if tabs[at].group.as_ref().is_some_and(|g| g.collapsed) {
        toggle(tabs, at);
    }
}

fn toggle(tabs: &mut [Tab], at: usize) {
    if let Some(group) = &tabs[at].group {
        let updated = Rc::new(Group {
            collapsed: !group.collapsed,
            ..(**group).clone()
        });
        assign(tabs, block(tabs, at), Some(updated));
    }
}

// Destination is a gap in the original order. Return the new start of the
// moved range. Slice rotations use no temporary heap allocation.
fn relocate(tabs: &mut [Tab], active: &mut usize, range: Range<usize>, gap: usize) -> usize {
    let len = range.len();
    let start = if gap < range.start {
        tabs[gap..range.end].rotate_right(len);
        gap
    } else if gap > range.end {
        tabs[range.start..gap].rotate_left(len);
        gap - len
    } else {
        return range.start;
    };
    // The moved owners keep their offsets. Only the tabs they crossed shift
    // in the opposite direction, by exactly the size of the block.
    if range.contains(active) {
        *active = start + (*active - range.start);
    } else if (gap..range.start).contains(active) {
        *active += len;
    } else if (range.end..gap).contains(active) {
        *active -= len;
    }
    start
}

fn detach(tabs: &mut [Tab], active: &mut usize, i: usize) -> usize {
    let span = block(tabs, i);
    tabs[i].group = None;
    if span.start == i || span.end == i + 1 {
        i
    } else {
        relocate(tabs, active, i..i + 1, span.end)
    }
}

// Pins occupy one ungrouped prefix. Crossing its boundary is always explicit.
fn toggle_pin(tabs: &mut [Tab], active: &mut usize, i: usize) {
    if tabs[i].private || tabs[i].vpn.active() {
        return;
    }
    let boundary = tabs.partition_point(|t| t.pinned);
    tabs[i].group = None;
    tabs[i].pinned = !tabs[i].pinned;
    relocate(tabs, active, i..i + 1, boundary);
}

fn after_tab(tabs: &[Tab], i: usize) -> usize {
    if tabs[i].pinned {
        tabs.partition_point(|t| t.pinned)
    } else {
        i + 1
    }
}

fn transfer(tabs: &mut [Tab], active: &mut usize, i: usize, j: usize, op: i32) {
    if tabs[i].pinned != tabs[j].pinned {
        return;
    }
    let gap = match op {
        2 => j,
        3 => j + 1,
        4 | 6 | 9 => block(tabs, j).end,
        5 | 7 => block(tabs, j).start,
        _ => return,
    };
    if matches!(op, 5 | 6) {
        if tabs[i].group.is_some() {
            relocate(tabs, active, block(tabs, i), gap);
        }
        return;
    }
    let group = if op == 7 || op == 9 {
        None
    } else {
        tabs[j].group.clone()
    };
    if group.is_some() && tabs[i].private != tabs[j].private {
        return;
    }
    if i == j && op != 7 && op != 9 {
        return;
    }
    tabs[i].group = group;
    let next = relocate(tabs, active, i..i + 1, gap);
    expand(tabs, next);
}

pub(super) fn available_id(tabs: &[Tab]) -> Result<u8> {
    let mut used = [false; 129];
    for id in tabs.iter().filter_map(group_id) {
        used[id as usize] = true;
    }
    (1..=128)
        .find(|&id| !used[id as usize])
        .ok_or_else(|| "Limite de grupos atingido.".into())
}

fn pair(tabs: &mut [Tab], active: &mut usize, i: usize, j: usize) -> Result<()> {
    if i == j
        || tabs[i].pinned
        || tabs[j].pinned
        || tabs[i].private != tabs[j].private
        || tabs[i].group.is_some()
        || tabs[j].group.is_some()
    {
        return Ok(());
    }
    let id = available_id(tabs)?;
    tabs[j].group = Some(Group::new(id, &format!("Grupo {id}"), (id - 1) % 6, false)?);
    transfer(tabs, active, i, j, 4);
    Ok(())
}

fn step(tabs: &mut [Tab], active: &mut usize, i: usize, right: bool) {
    let j = if right {
        i + 1
    } else if i > 0 {
        i - 1
    } else {
        return;
    };
    if j >= tabs.len() || tabs[i].pinned != tabs[j].pinned {
        return;
    }
    let gap = if group_id(&tabs[i]) == group_id(&tabs[j]) {
        if right { j + 1 } else { j }
    } else {
        let neighbour = block(tabs, j);
        tabs[i].group = None;
        if right {
            neighbour.end
        } else {
            neighbour.start
        }
    };
    relocate(tabs, active, i..i + 1, gap);
}

// Context menu results shared with popup::groupFirst / groupLast in native/menu.hpp.
const GROUP_FIRST: i32 = 5400;
const GROUP_LAST: i32 = 5401;

fn move_group(tabs: &mut [Tab], active: &mut usize, i: usize, action: i32) -> bool {
    if tabs[i].group.is_none() {
        return false;
    }
    let span = block(tabs, i);
    let gap = match action {
        81 if span.start > 0 && !tabs[span.start - 1].pinned => block(tabs, span.start - 1).start,
        82 if span.end < tabs.len() => block(tabs, span.end).end,
        GROUP_FIRST => tabs.partition_point(|t| t.pinned),
        GROUP_LAST => tabs.len(),
        _ => return false,
    };
    let previous = span.start;
    relocate(tabs, active, span, gap) != previous
}

impl Tab {
    pub(super) fn public_address(&self) -> Option<&str> {
        if self.private || self.vpn.active() {
            return None;
        }
        Some(
            self.queued
                .as_ref()
                .or(self.parked.as_ref())
                .map_or(self.url.as_str(), url::Url::as_str),
        )
    }

    pub(super) fn can_save_link(&self) -> bool {
        !self.private
            && !self.vpn.active()
            && !self.interrupted
            && !self.awaiting_profile
            && !self.awaiting_rules
            && !self.loading
            && (self.queued.is_some()
                || self.parked.is_some()
                || (!self.home()
                    && (self.reader.is_some() || self.page.has_document())
                    && !self.page.navigation.busy()))
    }

    pub(super) fn saved_link(&self) -> Option<url::Url> {
        if !self.can_save_link() {
            return None;
        }
        crate::address::dropped(self.public_address()?, false)
            .filter(|url| crate::google::check(url).is_ok())
    }

    pub(super) fn link_actions(&self) -> (bool, bool) {
        let save = self.can_save_link();
        (save, save && self.reader.is_none())
    }

    fn duplicate_target(&self) -> Option<url::Url> {
        if self.reader.is_some() {
            return None;
        }
        self.saved_link()
    }
}

impl Browser {
    fn refresh_order(&mut self) -> Result<()> {
        // The active page is unchanged. Leave sleep deadlines, controller bounds and focus alone.
        if self.shell.refresh_order(&self.tabs, self.active)? {
            Ok(())
        } else {
            self.render(false, false)
        }
    }
    pub(super) fn arrange(&mut self, source: u64, target: u64, op: i32) -> Result<()> {
        if self.panel != Panel::Page || self.shell.locked() || self.site.is_some() {
            return Ok(());
        }
        let Some(i) = self.tabs.iter().position(|t| t.id == source) else {
            return Ok(());
        };
        match op {
            0 => return self.tab_action(i, 68),
            10 if self.tabs[i].group.is_some() => return self.tab_action(i, 80),
            8 => return self.select(i),
            1 => toggle(&mut self.tabs, i),
            2..=7 | 9 | 11 => {
                let Some(j) = self.tabs.iter().position(|t| t.id == target) else {
                    return Ok(());
                };
                if op == 11 {
                    pair(&mut self.tabs, &mut self.active, i, j)?;
                } else {
                    transfer(&mut self.tabs, &mut self.active, i, j, op);
                }
            }
            _ => return Ok(()),
        }
        self.refresh_order()
    }

    pub(super) fn tab_action(&mut self, i: usize, cmd: i32) -> Result<()> {
        if i >= self.tabs.len()
            || self.panel != Panel::Page
            || self.shell.locked()
            || self.site.is_some()
        {
            return Ok(());
        }
        // UI action numbers shared with the native tab menu.
        let action = if cmd == 68 || cmd == 80 {
            self.shell.menu(
                (if cmd == 80 { 5200 } else { 5000 }) + i as i32,
                if cmd == 68 && self.release_target(i).is_some() {
                    1
                } else {
                    -1
                },
            )
        } else {
            cmd
        };
        if self.shell.locked() {
            return Ok(());
        }
        match action {
            -1 => return Err("Falha ao abrir o menu da aba.".into()),
            2 => return self.close(i),
            67 if !self.current().private => return self.reopen_closed(),
            92 if !self.current().private && !self.tabs[i].private => return self.toggle_sound(i),
            93 if !self.current().private => return self.toggle_solo(i),
            96 if !self.current().private => toggle_pin(&mut self.tabs, &mut self.active, i),
            97 if !self.current().private && !self.tabs[i].private => {
                return crate::favorites::add_tab(self, i);
            }
            98 => return self.toggle_split(i),
            99 => return self.choose_volume(i),
            100 => return self.game_menu(i),
            101 => return self.work_menu(i),
            94 if !self.current().private => {
                // Explicitly request the address. Never clone a form, history or POST body.
                let Some(target) = self.tabs[i].duplicate_target() else {
                    return Err("Esta página não pode ser duplicada pelo endereço.".into());
                };
                let last = self.append_tab(false)?;
                self.tabs[last].group = self.tabs[i].group.clone();
                self.tabs[last].muted = self.tabs[i].muted;
                self.tabs[last]
                    .page
                    .visual
                    .set(self.tabs[i].page.visual.get());
                self.tabs[last].queued = Some(target);
                self.tabs[last].restore_full =
                    self.tabs[i].queued.is_none() || self.tabs[i].restore_full;
                let gap = after_tab(&self.tabs, i);
                let next = relocate(&mut self.tabs, &mut self.active, last..last + 1, gap);
                return self.select(next);
            }
            91 => {
                let Some(target) = self.release_target(i) else {
                    return Ok(());
                };
                let id = self.tabs.get(i).ok_or("Aba inválida.")?.id;
                use crate::native::{Choice, choices};
                if !cfg!(feature = "dev-mcp")
                    && choices(&[
                        Choice::heading(
                            "Recarrega ao voltar",
                            "Você pode perder dados não salvos.",
                        ),
                        Choice::new("Cancelar", ""),
                        Choice::new("Liberar memória", "Manter a aba na barra").detail(),
                    ])? == 3
                    && self.tabs.get(i).is_some_and(|tab| tab.id == id)
                    && self.release_target(i).as_ref() == Some(&target)
                {
                    return self.release_confirmed(i);
                }
                return Ok(());
            }
            69 | 70 => step(&mut self.tabs, &mut self.active, i, action == 70),
            71 | 72 if !self.tabs[i].pinned => {
                let existing = self.tabs[i].group.as_deref().filter(|_| action == 72);
                let id = if let Some(g) = existing {
                    g.id
                } else {
                    available_id(&self.tabs)?
                };
                let color = existing.map_or((id - 1) % 6, |g| g.color);
                let name = existing.map_or_else(|| format!("Grupo {id}"), |g| g.name.clone());
                let (name, color) = if self.tabs[i].private || self.current().private {
                    (format!("Grupo {id}"), color)
                } else if let Some(values) =
                    self.shell
                        .group_editor(i, &name, color, existing.is_some())?
                {
                    values
                } else {
                    return Ok(());
                };
                if self.shell.locked() {
                    return Ok(());
                }
                let g = Group::new(id, &name, color, existing.is_some_and(|g| g.collapsed))?;
                if existing.is_some() {
                    let range = block(&self.tabs, i);
                    assign(&mut self.tabs, range, Some(g));
                } else {
                    let at = detach(&mut self.tabs, &mut self.active, i);
                    self.tabs[at].group = Some(g);
                }
            }
            73 => {
                detach(&mut self.tabs, &mut self.active, i);
            }
            74 => {
                let range = block(&self.tabs, i);
                assign(&mut self.tabs, range, None);
            }
            75 => toggle(&mut self.tabs, i),
            81 | 82 | GROUP_FIRST | GROUP_LAST => {
                if !move_group(&mut self.tabs, &mut self.active, i, action) {
                    return Ok(());
                }
            }
            76 | 77 => {
                let group = self.tabs[i].group.clone();
                let gap = if action == 76 && group.is_some() {
                    block(&self.tabs, i).end
                } else {
                    after_tab(&self.tabs, i)
                };
                let last = self.append_tab(self.tabs[i].private)?;
                self.tabs[last].vpn = self.tabs[i].vpn.clone();
                self.tabs[last].group = group;
                let next = relocate(&mut self.tabs, &mut self.active, last..last + 1, gap);
                return self.select(next);
            }
            78 | 79 => {
                let end = match (self.tabs[i].pinned, action) {
                    (true, 78) => 0,
                    (false, 79) => self.tabs.len(),
                    _ => self.tabs.partition_point(|t| t.pinned),
                };
                self.tabs[i].group = None;
                relocate(&mut self.tabs, &mut self.active, i..i + 1, end);
            }
            6000..=6127 => {
                let j = (action - 6000) as usize;
                if j >= self.tabs.len() || self.tabs[j].group.is_none() {
                    return Ok(());
                }
                transfer(&mut self.tabs, &mut self.active, i, j, 4);
            }
            _ => return Ok(()),
        }
        self.refresh_order()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn every_block_move_preserves_the_selected_owner_and_relative_order() {
        let mut tabs: Vec<_> = (1..=7).map(|id| Tab::new(id, 0, false)).collect();
        for first in 0..tabs.len() {
            for end in first + 1..=tabs.len() {
                for gap in 0..=tabs.len() {
                    for selected in 0..tabs.len() {
                        let mut expected: Vec<_> = tabs.iter().map(|t| t.id).collect();
                        let current = expected[selected];
                        let moved: Vec<_> = expected.drain(first..end).collect();
                        // Count only the owners preceding the gap that stayed in place.
                        let start = (0..gap).filter(|i| !(first..end).contains(i)).count();
                        expected.splice(start..start, moved);

                        let mut active = selected;
                        let at = relocate(&mut tabs, &mut active, first..end, gap);
                        assert_eq!((at, tabs[active].id), (start, current));
                        assert_eq!(tabs.iter().map(|t| t.id).collect::<Vec<_>>(), expected);
                    }
                }
            }
        }
    }

    #[test]
    fn stepping_a_group_skips_one_neighbour_without_crossing_pins() -> Result<()> {
        let mut tabs: Vec<_> = (1..=6).map(|id| Tab::new(id, 0, false)).collect();
        tabs[0].pinned = true;
        assign(&mut tabs, 1..3, Some(Group::new(1, "Aulas", 1, true)?));
        assign(&mut tabs, 3..5, Some(Group::new(2, "Pesquisa", 2, false)?));
        let mut active = 0;
        assert!(move_group(&mut tabs, &mut active, 4, 81));
        assert_eq!(
            tabs.iter().map(|t| t.id).collect::<Vec<_>>(),
            [1, 4, 5, 2, 3, 6]
        );
        assert!(!move_group(&mut tabs, &mut active, 1, 81));
        assert!(move_group(&mut tabs, &mut active, 1, 82));
        assert_eq!(
            tabs.iter().map(|t| t.id).collect::<Vec<_>>(),
            [1, 2, 3, 4, 5, 6]
        );
        assert_eq!(active, 0);
        Ok(())
    }

    #[test]
    fn moving_a_collapsed_group_to_either_edge_keeps_pins_and_selection() -> Result<()> {
        let mut tabs: Vec<_> = (1..=8).map(|id| Tab::new(id, 0, false)).collect();
        tabs[0].pinned = true;
        tabs[1].pinned = true;
        let group = Group::new(1, "Pesquisa", 3, true)?;
        assign(&mut tabs, 3..6, Some(group.clone()));
        assign(&mut tabs, 6..8, Some(Group::new(2, "Aulas", 0, false)?));
        let mut active = 4;
        assert!(move_group(&mut tabs, &mut active, 4, GROUP_FIRST));
        assert_eq!(
            tabs.iter().map(|t| t.id).collect::<Vec<_>>(),
            [1, 2, 4, 5, 6, 3, 7, 8]
        );
        assert_eq!((active, tabs[active].id), (3, 5));
        assert!(!move_group(&mut tabs, &mut active, 2, GROUP_FIRST));
        active = 6;
        assert!(move_group(&mut tabs, &mut active, 2, GROUP_LAST));
        assert_eq!(
            tabs.iter().map(|t| t.id).collect::<Vec<_>>(),
            [1, 2, 3, 7, 8, 4, 5, 6]
        );
        assert_eq!((active, tabs[active].id), (3, 7));
        assert_eq!(block(&tabs, 4), 3..5);
        assert!(
            tabs[5..]
                .iter()
                .all(|t| Rc::ptr_eq(t.group.as_ref().unwrap(), &group))
        );
        assert!(!move_group(&mut tabs, &mut active, 7, GROUP_LAST));
        assert!(!move_group(&mut tabs, &mut active, 0, GROUP_LAST));
        assert!(!move_group(&mut tabs, &mut active, 2, GROUP_FIRST));
        Ok(())
    }

    #[test]
    fn keyboard_and_drag_keep_the_same_group_at_the_tab_limit() -> Result<()> {
        let mut tabs: Vec<_> = (1..=128).map(|id| Tab::new(id, 0, false)).collect();
        let group = Group::new(1, "Equipe", 3, false)?;
        assign(&mut tabs, 0..128, Some(group.clone()));
        let mut active = 127;
        step(&mut tabs, &mut active, 127, false);
        assert_eq!((active, tabs[active].id, tabs[127].id), (126, 128, 127));
        transfer(&mut tabs, &mut active, 127, 126, 2);
        assert_eq!((active, tabs[active].id, tabs[126].id), (127, 128, 127));
        assert!(
            tabs.iter()
                .all(|t| t.group.as_ref().is_some_and(|g| Rc::ptr_eq(g, &group)))
        );
        Ok(())
    }

    #[test]
    fn pin_detaches_from_middle_and_preserves_active_and_group_order() -> Result<()> {
        let mut tabs: Vec<_> = (1..=6).map(|id| Tab::new(id, 0, id == 6)).collect();
        let mut active = 2;
        assign(&mut tabs, 1..4, Some(Group::new(1, "Equipe", 3, false)?));
        toggle_pin(&mut tabs, &mut active, 2);
        toggle_pin(&mut tabs, &mut active, 4);
        toggle_pin(&mut tabs, &mut active, 5);
        assert_eq!(
            tabs.iter().map(|t| t.id).collect::<Vec<_>>(),
            [3, 5, 1, 2, 4, 6]
        );
        assert_eq!(block(&tabs, 3), 3..5);
        assert!(tabs[0].group.is_none() && tabs[0].pinned && tabs[1].pinned);
        toggle_pin(&mut tabs, &mut active, 0);
        assert_eq!((tabs[0].id, tabs[active].id, active), (5, 3, 1));
        assert!(tabs[0].pinned && !tabs[1].pinned);
        Ok(())
    }
    #[test]
    fn moves_and_pairing_respect_pinned_boundary() -> Result<()> {
        let mut tabs: Vec<_> = (1..=5).map(|id| Tab::new(id, 0, false)).collect();
        let mut active = 4;
        tabs[0].pinned = true;
        tabs[1].pinned = true;
        assign(&mut tabs, 3..5, Some(Group::new(1, "Equipe", 3, false)?));
        pair(&mut tabs, &mut active, 0, 1)?;
        pair(&mut tabs, &mut active, 2, 0)?;
        step(&mut tabs, &mut active, 1, true);
        step(&mut tabs, &mut active, 2, false);
        for op in [2, 3, 4, 5, 6, 7, 9] {
            transfer(&mut tabs, &mut active, 0, 4, op);
            transfer(&mut tabs, &mut active, 3, 0, op);
        }
        assert_eq!(
            tabs.iter().map(|t| t.id).collect::<Vec<_>>(),
            [1, 2, 3, 4, 5]
        );
        assert!(tabs[..3].iter().all(|t| t.group.is_none()));
        assert_eq!(block(&tabs, 3), 3..5);
        transfer(&mut tabs, &mut active, 1, 0, 2);
        assert_eq!(tabs[0].id, 2);
        Ok(())
    }
    #[test]
    fn duplicate_requires_public_web_address_and_respects_lifecycle() {
        let mut t = Tab::new(4, 0, false);
        assert!(t.duplicate_target().is_none());
        t.queued = Some(url::Url::parse("https://example.org/one").unwrap());
        assert_eq!(t.duplicate_target().unwrap().path(), "/one");
        t.reader = Some(Box::default());
        assert!(!t.link_actions().1);
        t.reader = None;
        t.private = true;
        assert!(t.duplicate_target().is_none());
        t.private = false;
        t.queued = None;
        t.parked = Some(url::Url::parse("https://user:pass@example.org/").unwrap());
        assert!(t.duplicate_target().is_none());
        t.parked = Some(url::Url::parse("https://example.org/").unwrap());
        t.interrupted = true;
        assert!(t.duplicate_target().is_none());
    }
    #[test]
    fn hover_pair_is_contiguous_and_rechecks_privacy_and_stale_targets() {
        let mut tabs: Vec<_> = (1..=5).map(|id| Tab::new(id, 0, id == 5)).collect();
        let mut active = 0;
        pair(&mut tabs, &mut active, 0, 4).unwrap();
        assert!(tabs.iter().all(|t| t.group.is_none()));
        pair(&mut tabs, &mut active, 0, 3).unwrap();
        assert_eq!(tabs[active].id, 1);
        assert_eq!(block(&tabs, active), 2..4);
        assert_eq!(tabs[2].id, 4);
        pair(&mut tabs, &mut active, 0, 2).unwrap();
        assert!(tabs[0].group.is_none());
        assert_eq!(available_id(&tabs).unwrap(), 2);
    }
    #[test]
    fn all_drag_destinations_preserve_ids_selection_and_group_boundaries() {
        for op in [2, 3, 4, 5, 6, 7, 9] {
            for i in 0..8 {
                for j in 0..8 {
                    let mut tabs: Vec<_> = (1..=8).map(|id| Tab::new(id, 0, id == 8)).collect();
                    assign(
                        &mut tabs,
                        1..4,
                        Some(Group::new(1, "Estudos", 1, false).unwrap()),
                    );
                    assign(
                        &mut tabs,
                        4..6,
                        Some(Group::new(2, "Aulas", 3, true).unwrap()),
                    );
                    let mut active = 3;
                    transfer(&mut tabs, &mut active, i, j, op);
                    assert_eq!(tabs[active].id, 4);
                    let mut ids: Vec<_> = tabs.iter().map(|t| t.id).collect();
                    ids.sort_unstable();
                    assert_eq!(ids, [1, 2, 3, 4, 5, 6, 7, 8]);
                    for (index, t) in tabs.iter().enumerate() {
                        if let Some(id) = group_id(t) {
                            assert!(!t.private);
                            assert_eq!(
                                block(&tabs, index).len(),
                                tabs.iter().filter(|s| group_id(s) == Some(id)).count()
                            );
                        }
                    }
                }
            }
        }
    }
    #[test]
    fn drag_group_in_order_and_detach_middle_without_losing_active() {
        let mut tabs: Vec<_> = (1..=6).map(|id| Tab::new(id, 0, false)).collect();
        let mut active = 1;
        assign(
            &mut tabs,
            1..4,
            Some(Group::new(1, "Rust", 0, true).unwrap()),
        );
        transfer(&mut tabs, &mut active, 1, 5, 6);
        assert_eq!(
            tabs.iter().map(|t| t.id).collect::<Vec<_>>(),
            [1, 5, 6, 2, 3, 4]
        );
        assert_eq!(active, 3);
        expand(&mut tabs, active);
        assert!(!tabs[5].group.as_ref().unwrap().collapsed);
        assert_eq!(detach(&mut tabs, &mut active, 4), 5);
        assert_eq!(block(&tabs, 3), 3..5);
        assert_eq!(tabs[5].id, 3);
        step(&mut tabs, &mut active, 5, false);
        assert_eq!(
            tabs.iter().map(|t| t.id).collect::<Vec<_>>(),
            [1, 5, 6, 3, 2, 4]
        );
        assert_eq!(tabs[active].id, 2);
    }
}
