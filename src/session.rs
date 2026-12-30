//! One snapshot at normal window close. Never serialize a Tab or a WebView.
use crate::{Browser, Result, Tab, address, google, reader};
use std::{
    fs::{self, File},
    io::{self, Read, Write},
    path::Path,
};
use windows::{
    Win32::{
        Foundation::{HLOCAL, LocalFree},
        Security::Cryptography::*,
    },
    core::{GUID, PCWSTR},
};

const FILE: &str = "tabs-v1.bin";
const OFF: &str = "no-restore";
const MAX: u64 = 5 * 1024 * 1024;

pub(super) fn protect(bytes: &mut [u8], encrypt: bool) -> Result<Vec<u8>> {
    let input = CRYPT_INTEGER_BLOB {
        cbData: bytes.len().try_into()?,
        pbData: bytes.as_mut_ptr(),
    };
    let mut output = CRYPT_INTEGER_BLOB::default();
    // SAFETY: the input is live for the synchronous call. On success DPAPI
    // returns a LocalAlloc buffer; copy its exact length and free it once.
    unsafe {
        if encrypt {
            CryptProtectData(
                &input,
                PCWSTR::null(),
                None,
                None,
                None,
                CRYPTPROTECT_UI_FORBIDDEN,
                &mut output,
            )?;
        } else {
            CryptUnprotectData(
                &input,
                None,
                None,
                None,
                None,
                CRYPTPROTECT_UI_FORBIDDEN,
                &mut output,
            )?;
        }
        if output.pbData.is_null() {
            return Err("Sessão vazia".into());
        }
        let data = std::slice::from_raw_parts(output.pbData, output.cbData as usize).to_vec();
        LocalFree(Some(HLOCAL(output.pbData.cast())));
        Ok(data)
    }
}

fn remove(path: &Path) -> io::Result<()> {
    match fs::remove_file(path) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
        result => result,
    }
}

pub(super) fn set_enabled(dir: &Path, enabled: bool) -> Result<()> {
    fs::create_dir_all(dir)?;
    if enabled {
        remove(&dir.join(FILE))?;
        remove(&dir.join(OFF))?;
    } else {
        remove(&dir.join(FILE))?;
        File::create(dir.join(OFF))?;
    }
    Ok(())
}

// Indexes and the optional pinned prefix count only persisted public tabs.
// Keep the original tuple shapes for sessions without pins.
pub(super) type Entry<T> = (T, bool, bool, bool);
// OAuth responses can carry short-lived credentials in either component.
// Apply the same policy when reading sessions created by older versions.
fn restorable(raw: &str) -> bool {
    if raw.len() > 16384 {
        return false;
    }
    let Ok(url) = address::web_url(raw) else {
        return false;
    };
    let sensitive = |key: &str| {
        [
            "access_token",
            "id_token",
            "refresh_token",
            "token",
            "password",
            "reset_token",
            "api_key",
            "client_secret",
            "assertion",
            "SAMLResponse",
        ]
        .iter()
        .any(|name| key.eq_ignore_ascii_case(name))
    };
    let fragment_params = url
        .fragment()
        .and_then(|s| s.split_once('?').map(|(_, params)| params));
    for fields in [url.query(), url.fragment(), fragment_params]
        .into_iter()
        .flatten()
    {
        let mut code = false;
        let mut context = false;
        for (key, _) in url::form_urlencoded::parse(fields.as_bytes()) {
            if sensitive(&key) {
                return false;
            }
            code |= key.eq_ignore_ascii_case("code");
            context |= key.eq_ignore_ascii_case("state") || key.eq_ignore_ascii_case("iss");
        }
        if code && context {
            return false;
        }
    }
    true
}

fn entry(t: &Tab) -> Option<Entry<&str>> {
    let raw = t.public_address()?;
    if !raw.is_empty() && !restorable(raw) {
        return None;
    }
    let full = t.restore_full || (t.queued.is_none() && t.reader.is_none());
    Some((raw, t.reader.is_some(), full, t.protected))
}

fn save(dir: &Path, tabs: &[Tab], active: usize) -> Result<()> {
    let path = dir.join(FILE);
    let mut entries = Vec::with_capacity(tabs.len());
    let mut groups = Vec::new();
    let mut previous = None;
    let mut selected = 0;
    let mut pinned = 0;
    for (index, t) in tabs.iter().enumerate() {
        let Some(record) = entry(t) else { continue };
        if t.pinned {
            if pinned != entries.len() || t.group.is_some() {
                return Err("Ordem de abas fixadas inválida.".into());
            }
            pinned += 1;
        }
        if index < active {
            selected += 1;
        }
        if let Some(g) = &t.group {
            if previous == Some(g.id) {
                if let Some((_, count, _, _, _)) = groups.last_mut() {
                    *count += 1usize;
                }
            } else {
                groups.push((entries.len(), 1usize, &g.name, g.color, g.collapsed));
            }
        }
        previous = t.group.as_ref().map(|g| g.id);
        entries.push(record);
    }
    if entries.is_empty()
        || (pinned == 0
            && entries.len() == 1
            && entries[0].0.is_empty()
            && !entries[0].1
            && !entries[0].3
            && groups.is_empty())
    {
        remove(&path)?;
        return Ok(());
    }
    fs::create_dir_all(dir)?;
    if dir.join(OFF).try_exists()? {
        return Ok(());
    }
    // As in load, count retained predecessors to prefer the next tab if the active one was skipped.
    let selected = selected.min(entries.len() - 1);
    let mut data = if pinned != 0 {
        serde_json::to_vec(&(selected, entries, groups, pinned))?
    } else if groups.is_empty() {
        serde_json::to_vec(&(selected, entries))?
    } else {
        serde_json::to_vec(&(selected, entries, groups))?
    };
    save_encrypted(&path, &mut data)
}

pub(super) fn save_encrypted(path: &Path, data: &mut [u8]) -> Result<()> {
    let encrypted = protect(data, true)?;
    let temp = path.with_extension(format!("{:032x}.tmp", u128::from(GUID::new()?)));
    let mut f = File::create_new(&temp)?;
    let result = (|| {
        f.write_all(&encrypted)?;
        f.sync_all()?;
        drop(f);
        fs::rename(&temp, path)
    })();
    if result.is_err() {
        let _ = fs::remove_file(&temp);
    }
    result?;
    Ok(())
}

fn load(dir: &Path) -> Result<Option<(Vec<Tab>, usize)>> {
    let file = match File::open(dir.join(FILE)) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        result => result?,
    };
    let mut bytes = Vec::new();
    file.take(MAX + 1).read_to_end(&mut bytes)?;
    if bytes.is_empty() || bytes.len() as u64 > MAX {
        return Err("Tamanho de sessão inválido".into());
    }
    let plain = protect(&mut bytes, false)?;
    type Records = (usize, Vec<Entry<String>>);
    type SavedGroups = Vec<(usize, usize, String, u8, bool)>;
    type Grouped = (usize, Vec<Entry<String>>, SavedGroups);
    type Pinned = (usize, Vec<Entry<String>>, SavedGroups, usize);
    let (selected, entries, groups, pinned) = match serde_json::from_slice::<Records>(&plain) {
        Ok((i, t)) => (i, t, Vec::new(), 0),
        Err(_) => match serde_json::from_slice::<Grouped>(&plain) {
            Ok((i, t, g)) => (i, t, g, 0),
            Err(_) => serde_json::from_slice::<Pinned>(&plain)?,
        },
    };
    if selected >= entries.len() || entries.len() > 128 || pinned > entries.len() {
        return Err("Sessão inválida".into());
    }
    // Group offsets refer to the original file, including addresses rejected
    // by a newer policy. Map boundaries only after checking their original range.
    let mut boundaries = Vec::with_capacity(entries.len() + 1);
    let mut tabs = Vec::with_capacity(entries.len());
    for (i, record) in entries.into_iter().enumerate() {
        boundaries.push(tabs.len());
        if let Ok(mut tab) = restore(tabs.len() as u64 + 1, 0, record) {
            tab.pinned = i < pinned;
            tabs.push(tab);
        }
    }
    if tabs.is_empty() {
        return Err("Nenhum endereço da sessão pôde ser recuperado.".into());
    }
    let selected = boundaries[selected].min(tabs.len() - 1);
    let original_len = boundaries.len();
    boundaries.push(tabs.len());
    let mut end = pinned;
    for (id, (start, count, name, color, collapsed)) in groups.into_iter().enumerate() {
        if start < end || count == 0 || start >= original_len || count > original_len - start {
            return Err("Intervalo de grupo inválido".into());
        }
        end = start + count;
        let group = crate::tabs::Group::new((id + 1) as u8, &name, color, collapsed)?;
        for t in &mut tabs[boundaries[start]..boundaries[end]] {
            t.group = Some(group.clone());
        }
    }
    Ok(Some((tabs, selected)))
}

fn restore(id: u64, now: u64, (raw, reading, full, protected): Entry<String>) -> Result<Tab> {
    let mut t = Tab::new(id, now, false);
    if reading {
        t.reader = Some(Box::default());
        t.title = "Leitura".into();
    }
    if !raw.is_empty() {
        if !restorable(&raw) {
            return Err("Endereço inválido".into());
        }
        let url = if reading {
            reader::address(&raw)?
        } else {
            url::Url::parse(&raw)?
        };
        google::check(&url)?;
        t.title = url.host_str().unwrap_or("Em espera").into();
        t.queued = Some(url);
        t.restore_full = full;
    }
    t.protected = protected;
    Ok(t)
}

fn resume(dir: &Path, enabled: &mut bool) -> Result<Option<(Vec<Tab>, usize)>> {
    // A failed read must never turn into an empty session write at shutdown.
    *enabled = false;
    if dir.join(OFF).try_exists()? {
        return Ok(None);
    }
    let session = load(dir)?;
    *enabled = true;
    Ok(session)
}

// In-memory undo keeps the original slot and a non-owning group identity.
// Recycled numeric IDs must not attach a restored tab to an unrelated group.
pub(super) struct Closed {
    entry: Entry<String>,
    index: usize,
    pinned: bool,
    muted: bool,
    visual: crate::site_visual::Modes,
    group: Option<(std::rc::Weak<crate::tabs::Group>, usize)>,
}

impl Closed {
    fn capture(tabs: &[Tab], index: usize) -> Option<Self> {
        let tab = tabs.get(index)?;
        let (raw, reading, full, protected) = entry(tab)?;
        if raw.is_empty() {
            return None;
        }
        Some(Self {
            entry: (raw.to_owned(), reading, full, protected),
            index,
            pinned: tab.pinned,
            muted: tab.muted,
            visual: tab.page.visual.get(),
            group: tab.group.as_ref().map(|g| {
                let offset = index - crate::tabs::block(tabs, index).start;
                (std::rc::Rc::downgrade(g), offset)
            }),
        })
    }

    fn reopen(self, tabs: &[Tab], id: u64, now: u64) -> Result<(usize, Tab)> {
        let mut tab = restore(id, now, self.entry)?;
        tab.pinned = self.pinned;
        tab.muted = self.muted;
        tab.page.visual.set(self.visual);
        let boundary = tabs.partition_point(|t| t.pinned);
        if self.pinned {
            return Ok((self.index.min(boundary), tab));
        }
        if let Some((group, offset)) = self.group
            && let Some(original) = group.upgrade()
            && let Some(i) = tabs.iter().position(|t| {
                t.group
                    .as_ref()
                    .is_some_and(|g| std::rc::Rc::ptr_eq(g, &original))
            })
        {
            let span = crate::tabs::block(tabs, i);
            tab.group = Some(original);
            return Ok(((span.start + offset).min(span.end), tab));
        }
        // Pins may have moved and a new group may straddle the old gap.
        let mut gap = self.index.clamp(boundary, tabs.len());
        if gap < tabs.len() && tabs[gap].group.is_some() {
            let span = crate::tabs::block(tabs, gap);
            if gap != span.start {
                gap = span.end;
            }
        }
        Ok((gap, tab))
    }
}

impl Browser {
    pub(super) fn remember_closed(&mut self, index: usize) {
        if !self.restore_tabs || self.current().private || self.site.is_some() {
            return;
        }
        if let Some(record) = Closed::capture(&self.tabs, index) {
            if self.closed.len() == 8 {
                self.closed.remove(0);
            }
            self.closed.push(record);
        }
    }

    pub(super) fn reopen_closed(&mut self) -> Result<()> {
        if self.tabs.len() >= 128 {
            return Err("Limite de 128 abas atingido.".into());
        }
        if let Some(record) = self.closed.pop() {
            let (at, tab) = record.reopen(&self.tabs, self.next_id, self.now())?;
            self.expand_site();
            self.next_id += 1;
            self.tabs.insert(at, tab);
            // Keep the previous owner selected until foreground() records the switch.
            if self.active >= at {
                self.active += 1;
            }
            self.select(at)?;
        }
        Ok(())
    }

    pub(super) fn restore_session(&mut self, dir: &Path) -> Result<()> {
        self.session_dir = Some(dir.to_owned());
        if let Some((tabs, active)) = resume(dir, &mut self.restore_tabs)? {
            self.active = active;
            self.next_id = tabs.len() as u64 + 1;
            self.tabs = tabs;
        }
        Ok(())
    }

    pub(super) fn save_session(&self, last_closed: bool) {
        if self.restore_tabs
            && let Some(dir) = &self.session_dir
            && save(dir, if last_closed { &[] } else { &self.tabs }, self.active).is_err()
        {
            #[cfg(not(feature = "dev-mcp"))]
            crate::native::error("Não foi possível salvar as abas desta janela.");
            #[cfg(feature = "dev-mcp")]
            eprintln!("Falha ao salvar sessão de teste.");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn undo_follows_the_live_group_and_restores_modes_without_a_view() -> Result<()> {
        let mut tabs: Vec<_> = (1..=5).map(|id| Tab::new(id, 0, false)).collect();
        let group = crate::tabs::Group::new(1, "Material", 0, false)?;
        for t in &mut tabs[1..4] {
            t.group = Some(group.clone());
        }
        tabs[2].url = "https://example.org/guia".into();
        tabs[2].muted = true;
        tabs[2].protected = true;
        let visual = crate::site_visual::Modes {
            dark: true,
            modern: crate::site_visual::Modern::Automatic,
        };
        tabs[2].page.visual.set(visual);
        let record = Closed::capture(&tabs, 2).unwrap();
        tabs.remove(2);
        tabs.remove(0);
        let (at, t) = record.reopen(&tabs, 6, 2)?;
        assert_eq!(at, 1);
        assert_eq!(t.id, 6);
        assert!(std::rc::Rc::ptr_eq(t.group.as_ref().unwrap(), &group));
        assert!(t.protected && t.muted && t.view.is_none());
        assert_eq!(t.page.visual.get(), visual);
        assert_eq!(t.queued.unwrap().as_str(), "https://example.org/guia");
        Ok(())
    }

    #[test]
    fn undo_never_splits_a_new_group_or_crosses_the_pinned_prefix() -> Result<()> {
        let mut tabs: Vec<_> = (1..=5).map(|id| Tab::new(id, 0, false)).collect();
        tabs[2].group = Some(crate::tabs::Group::new(1, "Antigo", 0, false)?);
        tabs[2].url = "https://example.org/".into();
        let record = Closed::capture(&tabs, 2).unwrap();
        tabs.remove(2);
        let reused = crate::tabs::Group::new(1, "Novo", 1, false)?;
        for t in &mut tabs[1..3] {
            t.group = Some(reused.clone());
        }
        let (at, t) = record.reopen(&tabs, 6, 2)?;
        assert_eq!(at, 3);
        assert!(t.group.is_none() && !t.pinned);
        tabs[0].url = "https://example.org/".into();
        let plain = Closed::capture(&tabs, 0).unwrap();
        tabs[0].pinned = true;
        assert_eq!(plain.reopen(&tabs, 7, 3)?.0, 1);
        let pin = Closed::capture(&tabs, 0).unwrap();
        tabs.remove(0);
        let (at, t) = pin.reopen(&tabs, 8, 4)?;
        assert_eq!(at, 0);
        assert!(t.pinned && t.group.is_none());
        Ok(())
    }

    #[test]
    fn undo_rejects_private_sensitive_and_blank_addresses() {
        let mut tabs = [Tab::new(1, 0, false)];
        assert!(Closed::capture(&tabs, 0).is_none());
        tabs[0].url = "https://example.org/?access_token=secret".into();
        assert!(Closed::capture(&tabs, 0).is_none());
        tabs[0].url = "https://example.org/".into();
        tabs[0].private = true;
        assert!(Closed::capture(&tabs, 0).is_none());
    }

    #[test]
    fn saving_an_omitted_selection_prefers_the_next_tab_then_the_last() -> Result<()> {
        let dir = std::env::temp_dir().join(format!("vh-{:032x}", u128::from(GUID::new()?)));
        let mut tabs: Vec<_> = (1..=5).map(|id| Tab::new(id, 0, id == 3)).collect();
        tabs[0].pinned = true;
        tabs[1].url = "https://example.org/?token=secret".into();
        tabs[3].url = "https://example.org/next".into();
        tabs[3].group = Some(crate::tabs::Group::new(1, "Grupo", 0, false)?);
        tabs[4].url = "https://example.org/#access_token=secret".into();
        for (active, expected) in [(0, 0), (1, 1), (2, 1), (3, 1), (4, 1)] {
            save(&dir, &tabs, active)?;
            let (restored, selected) = load(&dir)?.unwrap();
            assert_eq!((restored.len(), selected), (2, expected), "active={active}");
            assert!(restored[0].pinned && restored[1].group.is_some());
            assert_eq!(restored[1].queued.as_ref().unwrap().path(), "/next");
        }
        remove(&dir.join(FILE))?;
        fs::remove_dir(dir)?;
        Ok(())
    }

    #[test]
    fn a_single_home_tab_keeps_its_manual_protection() -> Result<()> {
        let dir = std::env::temp_dir().join(format!("vh-{:032x}", u128::from(GUID::new()?)));
        let mut tab = Tab::new(1, 0, false);
        tab.protected = true;
        save(&dir, std::slice::from_ref(&tab), 0)?;
        let (tabs, selected) = load(&dir)?.unwrap();
        assert!(tabs[selected].home() && tabs[selected].protected);
        tab.protected = false;
        save(&dir, &[tab], 0)?;
        assert!(load(&dir)?.is_none());
        fs::remove_dir(dir)?;
        Ok(())
    }

    #[test]
    fn regression_blocked_address_keeps_other_tabs_and_group_boundaries() -> Result<()> {
        let dir = std::env::temp_dir().join(format!("vh-{:032x}", u128::from(GUID::new()?)));
        fs::create_dir(&dir)?;
        let file = dir.join(FILE);
        let blocked = ("https://www.google.com/gen_204", false, true, false);
        let records = [
            blocked,
            ("https://example.org/pinned", false, true, false),
            blocked,
            ("https://example.org/group", false, true, true),
            ("https://example.org/end", false, true, false),
        ];
        let result = (|| -> Result<()> {
            for (selected, expected) in [(0, 0), (2, 1), (3, 1), (4, 2)] {
                let mut data =
                    serde_json::to_vec(&(selected, records, [(2, 2, "A", 2, false)], 2))?;
                save_encrypted(&file, &mut data)?;
                let (tabs, active) = load(&dir)?.unwrap();
                assert_eq!((tabs.len(), active), (3, expected));
                assert!(tabs[0].pinned && !tabs[1].pinned);
                assert_eq!(tabs[1].group.as_ref().unwrap().name, "A");
                assert!(tabs[1].protected && tabs[2].group.is_none());
                assert_eq!(tabs[1].queued.as_ref().unwrap().path(), "/group");
                assert_eq!(tabs[2].id, 3);
            }
            let mut data = serde_json::to_vec(&(0, [blocked]))?;
            save_encrypted(&file, &mut data)?;
            assert!(load(&dir).is_err());
            Ok(())
        })();
        remove(&file)?;
        fs::remove_dir(dir)?;
        result
    }
    #[test]
    fn credentials_never_enter_the_session_or_reopen() {
        for suffix in [
            "?code=a&state=b",
            "#access%5Ftoken=a",
            "#/route?ID_TOKEN=b",
            "?SAMLResponse=x",
            "?token=x?y",
        ] {
            let mut t = Tab::new(1, 0, false);
            t.url = format!("https://example.org/{suffix}");
            assert!(entry(&t).is_none());
            assert!(restore(1, 0, (t.url, false, true, false)).is_err());
        }
        assert!(restorable("https://example.org/?code=pt#intro"));
    }

    #[test]
    fn pinned_prefix_survives_restore_and_excludes_groups() -> Result<()> {
        let dir = std::env::temp_dir().join(format!("vh-{:032x}", u128::from(GUID::new()?)));
        let mut pinned = Tab::new(1, 0, false);
        pinned.pinned = true;
        save(&dir, std::slice::from_ref(&pinned), 0)?;
        assert!(load(&dir)?.unwrap().0[0].pinned);
        let mut grouped = Tab::new(3, 0, false);
        grouped.group = Some(crate::tabs::Group::new(1, "Grupo", 0, true)?);
        save(&dir, &[pinned, Tab::new(2, 0, true), grouped], 2)?;
        let (tabs, active) = load(&dir)?.unwrap();
        assert_eq!((tabs.len(), active), (2, 1));
        assert!(tabs[0].pinned && !tabs[1].pinned && tabs[1].group.is_some());
        let file = dir.join(FILE);
        let records = [("https://example.org/", false, true, false)];
        let mut legacy = serde_json::to_vec(&(0, records))?;
        save_encrypted(&file, &mut legacy)?;
        assert!(!load(&dir)?.unwrap().0[0].pinned);
        for count in [1, 2] {
            let mut data = serde_json::to_vec(&(0, records, [(0, 1, "A", 0, false)], count))?;
            save_encrypted(&file, &mut data)?;
            assert!(load(&dir).is_err());
        }
        remove(&file)?;
        fs::remove_dir(dir)?;
        Ok(())
    }
    #[test]
    fn groups_restore_with_order_and_never_include_private_names() -> Result<()> {
        let dir = std::env::temp_dir().join(format!("vh-{:032x}", u128::from(GUID::new()?)));
        let mut tabs: Vec<_> = (1..=4).map(|id| Tab::new(id, 0, id == 1)).collect();
        tabs[0].group = Some(crate::tabs::Group::new(3, "Segredo", 4, false)?);
        let public = crate::tabs::Group::new(5, "Programação", 2, true)?;
        tabs[2].group = Some(public.clone());
        tabs[3].group = Some(public);
        save(&dir, &tabs, 3)?;
        let file = dir.join(FILE);
        let plain = protect(&mut fs::read(&file)?, false)?;
        assert!(!String::from_utf8(plain)?.contains("Segredo"));
        let (loaded, selected) = load(&dir)?.unwrap();
        assert_eq!((loaded.len(), selected), (3, 2));
        assert!(loaded[0].group.is_none());
        let group = loaded[1].group.as_ref().unwrap();
        assert_eq!(group.name, "Programação");
        assert_eq!(group.color, 2);
        assert!(group.collapsed);
        assert!(std::rc::Rc::ptr_eq(
            group,
            loaded[2].group.as_ref().unwrap()
        ));
        let mut invalid = serde_json::to_vec(&(
            0,
            [("https://example.org", false, true, false)],
            [(0, usize::MAX, "A", 0, false)],
        ))?;
        fs::write(&file, protect(&mut invalid, true)?)?;
        assert!(load(&dir).is_err());
        remove(&file)?;
        fs::remove_dir(dir)?;
        Ok(())
    }
    #[test]
    fn session_round_trip_is_private_filtered_lazy_and_bounded() -> Result<()> {
        let dir = std::env::temp_dir().join(format!("vh-{:032x}", u128::from(GUID::new()?)));
        let mut web = Tab::new(1, 0, false);
        web.url = "https://example.org/test?q=meu-segredo".into();
        web.protected = true;
        let mut private = Tab::new(2, 0, true);
        private.url = "https://private.invalid/never".into();
        let mut queued = Tab::new(3, 0, false);
        queued.queued = Some(url::Url::parse("https://example.org/later")?);
        let mut article = Tab::new(4, 0, false);
        article.url = "https://example.org/article".into();
        article.reader = Some(Box::default());
        let mut parked = Tab::new(5, 0, false);
        parked.parked = Some(url::Url::parse("https://example.org/cold")?);
        save(
            &dir,
            &[web, private, queued, article, parked, Tab::new(6, 0, false)],
            3,
        )?;
        let path = dir.join(FILE);
        let mut sealed = fs::read(&path)?;
        assert!(!String::from_utf8_lossy(&sealed).contains("meu-segredo"));
        assert!(!String::from_utf8(protect(&mut sealed, false)?)?.contains("private.invalid"));
        let (tabs, active) = load(&dir)?.unwrap();
        assert_eq!((tabs.len(), active), (5, 2));
        assert!(
            tabs.iter()
                .all(|t| !t.private && t.view.is_none() && !t.loading)
        );
        assert!(tabs[0].protected && tabs[0].restore_full);
        assert_eq!(
            tabs[0].queued.as_ref().unwrap().query(),
            Some("q=meu-segredo")
        );
        assert_eq!(tabs[1].queued.as_ref().unwrap().path(), "/later");
        assert!(tabs[2].reader.is_some());
        assert_eq!(tabs[3].queued.as_ref().unwrap().path(), "/cold");
        assert!(tabs[4].queued.is_none());
        save(&dir, &tabs, active)?;
        let (again, index) = load(&dir)?.unwrap();
        assert!(again[0].restore_full && index == 2);
        sealed[0] ^= 1;
        fs::write(&path, sealed)?;
        assert!(load(&dir).is_err());
        let mut enabled = true;
        assert!(resume(&dir, &mut enabled).is_err());
        assert!(!enabled);
        assert!(path.exists());
        set_enabled(&dir, false)?;
        assert!(resume(&dir, &mut enabled)?.is_none() && !enabled);
        assert!(!path.exists());
        save(&dir, &tabs, 0)?;
        assert!(load(&dir)?.is_none());
        set_enabled(&dir, true)?;
        assert!(resume(&dir, &mut enabled)?.is_none() && enabled);
        save(&dir, &tabs, 0)?;
        save(&dir, &[Tab::new(2, 0, true)], 0)?;
        assert!(load(&dir)?.is_none());
        fs::remove_dir(dir)?;
        Ok(())
    }
}
