//! Synchronous Windows x64 dialog. Rust owns all strings for the duration of
//! vh_work on the UI thread. No callbacks or native allocations cross the ABI.
use super::{Project, Result, Tab, Url, audio};
use crate::native::wide;
use std::collections::HashMap;

pub(super) enum Source {
    Window,
    Group,
}

pub(super) enum Action {
    Close,
    Create {
        name: String,
        color: u8,
        source: Source,
    },
    Edit(usize, String, u8, Option<Source>),
    Delete(usize),
    Queue(usize, u128),
    Open(usize, usize),
    Append(usize),
    Remove(usize, usize),
    Split,
    Layout(usize),
    Audio,
}

#[repr(C)]
struct Row {
    title: *const u16,
    detail: *const u16,
    count: i32,
    state: i32,
}

const _: () = {
    assert!(size_of::<Row>() == 24 && align_of::<Row>() == 8);
    assert!(std::mem::offset_of!(Row, count) == 16);
};

unsafe extern "C" {
    fn vh_work(
        rows: *const Row,
        len: usize,
        flags: i32,
        selection: *mut i32,
        name: *mut u16,
        visible_mask: *mut u64,
    ) -> i32;
}

fn display(url: &Url) -> (&str, &str) {
    (
        &url[url::Position::BeforeHost..url::Position::AfterPort],
        url.path(),
    )
}

pub(super) fn show(
    projects: &[Project],
    window: &[Url],
    grouped: &[Url],
    tabs: &[Tab],
    open: &HashMap<&str, usize>,
    at: usize,
) -> Result<Action> {
    let tab = &tabs[at];
    let current = tab.saved_link();
    let mut strings = Vec::new();
    let mut rows = Vec::new();
    let mut add = |title: &str, detail: &str, count: usize, state| {
        let pair = (wide(title), wide(detail));
        rows.push(Row {
            title: pair.0.as_ptr(),
            detail: pair.1.as_ptr(),
            count: count as i32,
            state,
        });
        strings.push(pair);
    };
    let mut section = |name: &str, color: u8, links: &[Url]| {
        add(name, "", links.len(), color.into());
        for url in links {
            let (title, detail) = display(url);
            let state = match open.get(url.as_str()) {
                Some(&i) if tabs[i].queued.is_some() => 2,
                Some(_) => 1,
                None => 0,
            };
            add(
                title,
                detail,
                0,
                state | if current.as_ref() == Some(url) { 4 } else { 0 },
            );
        }
    };
    section("Janela", (projects.len() % 6) as u8, window);
    section(
        tab.group.as_ref().map_or("Grupo", |g| &g.name),
        tab.group.as_ref().map_or(0, |g| g.color),
        grouped,
    );
    for p in projects {
        section(&p.name, p.color, &p.links);
    }
    let flags = i32::from(current.is_some())
        | (i32::from(
            tab.can_pair()
                && tabs
                    .iter()
                    .enumerate()
                    .any(|(i, t)| i != at && t.can_pair()),
        ) << 1)
        | (i32::from(tab.pane.is_some()) << 2)
        | (i32::from(tab.sound_controls()) << 3)
        | (i32::from(tabs.iter().any(|t| t.mix == audio::Mix::Solo)) << 4);
    let mut selection = [0_i32; 3];
    let mut name = [0_u16; 33];
    let mut visible_mask = [0_u64; 2];
    // SAFETY: all UTF-16 strings are NUL terminated and live in strings.
    // vh_work borrows rows synchronously and writes at most three indices,
    // 33 UTF-16 units and two 64-bit words (one bit per project link).
    let result = unsafe {
        vh_work(
            rows.as_ptr(),
            rows.len(),
            flags,
            selection.as_mut_ptr(),
            name.as_mut_ptr(),
            visible_mask.as_mut_ptr(),
        )
    };
    let [index, link, color] = selection;
    let index = index as usize;
    let link = link as usize;
    let project = projects.get(index);
    let valid_link = project.is_some_and(|p| link < p.links.len());
    let name =
        || String::from_utf16(&name[..name.iter().position(|&c| c == 0).unwrap_or(name.len())]);
    Ok(match result {
        0 => Action::Close,
        1 | 2 => Action::Create {
            name: name()?,
            color: color.try_into()?,
            source: if result == 2 {
                Source::Group
            } else {
                Source::Window
            },
        },
        3 | 14 | 15 if project.is_some() => Action::Edit(
            index,
            name()?,
            color.try_into()?,
            match result {
                14 => Some(Source::Window),
                15 => Some(Source::Group),
                _ => None,
            },
        ),
        4 if project.is_some() => Action::Delete(index),
        5 if project.is_some() => Action::Queue(
            index,
            u128::from(visible_mask[0]) | (u128::from(visible_mask[1]) << 64),
        ),
        6 if valid_link => Action::Open(index, link),
        7 if project.is_some() => Action::Append(index),
        8 if valid_link => Action::Remove(index, link),
        9 => Action::Split,
        10..=12 => Action::Layout((result - 10) as usize),
        13 => Action::Audio,
        _ => return Err("Falha ao abrir o painel Trabalho.".into()),
    })
}

#[cfg(test)]
#[test]
fn preview_hides_query_and_fragment() -> Result<()> {
    let url = Url::parse("https://example.org:444/tasks?id=private#name")?;
    assert_eq!(display(&url), ("example.org:444", "/tasks"));
    Ok(())
}
