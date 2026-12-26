//! Explicit local collections. No page titles, documents or form data.
mod panel;
use crate::{Browser, Panel, Result, Tab, address, audio, google, session, tabs};
use panel::{Action, Source};
use std::{
    collections::{HashMap, HashSet},
    fs::{self, File},
    io::{ErrorKind, Read},
    path::{Path, PathBuf},
    time::SystemTime,
};
use url::Url;

const MAX_BYTES: u64 = 4 << 20;
const MAX_PROJECTS: usize = 24;

#[derive(Debug, PartialEq)]
struct Project {
    name: String,
    color: u8,
    links: Vec<Url>,
}

impl Project {
    fn new(name: &str, color: u8, links: Vec<Url>) -> Result<Self> {
        let group = tabs::Group::new(1, name, color, false)?;
        if links.is_empty() || links.len() > 128 {
            return Err("Um projeto precisa ter de 1 a 128 links.".into());
        }
        Ok(Self {
            name: group.name.clone(),
            color,
            links,
        })
    }
}

fn validate(projects: &[Project]) -> Result<()> {
    if projects.is_empty() || projects.len() > MAX_PROJECTS {
        return Err("Limite de 24 projetos por perfil.".into());
    }
    let mut names = HashSet::new();
    for p in projects {
        if !names.insert(p.name.to_lowercase()) {
            return Err("Já existe um projeto com esse nome.".into());
        }
        if p.links.is_empty() || p.links.len() > 128 {
            return Err("Um projeto precisa ter de 1 a 128 links.".into());
        }
    }
    Ok(())
}

fn path(b: &Browser) -> Result<PathBuf> {
    Ok(b.ctx
        .data_directory()
        .ok_or("Perfil indisponível.")?
        .join("work-v1.bin"))
}

fn revision(path: &Path) -> Result<Option<(SystemTime, u64)>> {
    match fs::metadata(path) {
        Ok(meta) => Ok(Some((meta.modified()?, meta.len()))),
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e.into()),
    }
}

fn collect_links(tabs: &[Tab], group: Option<u8>) -> Vec<Url> {
    let mut links = Vec::new();
    for t in tabs {
        if group.is_none_or(|id| t.group.as_ref().is_some_and(|g| g.id == id))
            && let Some(url) = t.saved_link()
            && !links.contains(&url)
        {
            links.push(url);
        }
    }
    links
}

fn store(path: &Path, projects: &[Project]) -> Result<()> {
    validate(projects)?;
    let rows: Vec<_> = projects
        .iter()
        .map(|p| {
            (
                &p.name,
                p.color,
                p.links.iter().map(Url::as_str).collect::<Vec<_>>(),
            )
        })
        .collect();
    let mut data = serde_json::to_vec(&(2, rows))?;
    if data.len() as u64 > MAX_BYTES - 8192 {
        return Err("Os projetos excedem o limite de tamanho.".into());
    }
    fs::create_dir_all(path.parent().ok_or("Perfil indisponível.")?)?;
    session::save_encrypted(path, &mut data)
}

fn load(path: &Path) -> Result<Vec<Project>> {
    let mut data = Vec::new();
    File::open(path)?
        .take(MAX_BYTES + 1)
        .read_to_end(&mut data)?;
    if data.is_empty() || data.len() as u64 > MAX_BYTES {
        return Err("Tamanho de espaço de trabalho inválido.".into());
    }
    let plain = session::protect(&mut data, false)?;
    type Catalog = (u8, Vec<(String, u8, Vec<String>)>);
    // The original format was just a list of URLs. Preserve its order and
    // leave the file untouched until the user explicitly changes a project.
    let records = match serde_json::from_slice::<Catalog>(&plain) {
        Ok((2, records)) => records,
        Ok(_) => return Err("Versão de projetos incompatível.".into()),
        Err(_) => vec![("Trabalho".into(), 0, serde_json::from_slice(&plain)?)],
    };
    if records.len() > MAX_PROJECTS {
        return Err("Catálogo de projetos inválido.".into());
    }
    let mut projects = Vec::with_capacity(records.len());
    for (name, color, entries) in records {
        if entries.is_empty() || entries.len() > 128 {
            return Err("Espaço de trabalho inválido.".into());
        }
        let mut links = Vec::with_capacity(entries.len());
        for raw in entries {
            let url = address::dropped(&raw, false).ok_or("Endereço de trabalho inválido.")?;
            google::check(&url)?;
            if !links.contains(&url) {
                links.push(url);
            }
        }
        projects.push(Project::new(&name, color, links)?);
    }
    validate(&projects)?;
    Ok(projects)
}

// The panel status and the target of "Abrir link" must agree on duplicates.
fn open_tabs(tabs: &[Tab]) -> HashMap<&str, usize> {
    let mut open = HashMap::new();
    for (i, tab) in tabs.iter().enumerate() {
        if let Some(address) = tab.public_address() {
            let index = open.entry(address).or_insert(i);
            if tabs[*index].queued.is_some() && tab.queued.is_none() {
                *index = i;
            }
        }
    }
    open
}

fn missing_links(tabs: &[Tab], mut links: Vec<Url>) -> Result<Vec<Url>> {
    // A link already loading counts as open. A private visit must never
    // change the outcome of opening an ordinary workspace.
    let open: HashSet<_> = tabs.iter().filter_map(Tab::public_address).collect();
    links.retain(|url| !open.contains(url.as_str()));
    if tabs.len() + links.len() > 128 {
        return Err(
            "Feche algumas abas para abrir o espaço inteiro. O limite é de 128 abas.".into(),
        );
    }
    Ok(links)
}

impl Browser {
    fn open_work(&mut self, project: &Project) -> Result<usize> {
        let links = missing_links(&self.tabs, project.links.clone())?;
        let count = links.len();
        if count == 0 {
            return Ok(0);
        }
        let id = tabs::available_id(&self.tabs)?;
        let group = tabs::Group::new(id, &project.name, project.color, false)?;
        for url in links {
            let index = self.append_tab(false)?;
            let tab = &mut self.tabs[index];
            tab.group = Some(group.clone());
            tab.title = url.host_str().unwrap_or("Em espera").into();
            tab.queued = Some(url);
        }
        self.render(false, false)?;
        Ok(count)
    }

    pub(super) fn work_menu(&mut self, i: usize) -> Result<()> {
        #[cfg(feature = "dev-mcp")]
        if self.ai || self.testing {
            return Ok(());
        }
        if self.panel != Panel::Page
            || self.shell.locked()
            || self.site.is_some()
            || self.current().private
            || self.tabs.get(i).is_none_or(|t| t.private)
        {
            return Ok(());
        }
        let file = path(self)?;
        let original = revision(&file)?;
        let mut projects = if original.is_some() {
            load(&file)?
        } else {
            Vec::new()
        };
        let tab = &self.tabs[i];
        let window = collect_links(&self.tabs, None);
        let grouped = tab
            .group
            .as_ref()
            .map_or_else(Vec::new, |g| collect_links(&self.tabs, Some(g.id)));
        let open = open_tabs(&self.tabs);
        let action = panel::show(&projects, &window, &grouped, &self.tabs, &open, i)?;
        if self.shell.locked() {
            return Ok(());
        }
        match action {
            Action::Close => return Ok(()),
            Action::Split => return self.toggle_split(i),
            Action::Layout(which) if tab.pane.is_some() => return self.adjust_panes(i, which),
            Action::Layout(_) => return Ok(()),
            Action::Audio => {
                if self.tabs.iter().any(|t| t.mix == audio::Mix::Solo) {
                    self.route_audio(None)?;
                    return self.render(false, false);
                }
                return self.toggle_solo(i);
            }
            _ => {}
        }
        if revision(&file)? != original {
            return Err("Os projetos mudaram. Abra Trabalho novamente.".into());
        }
        match action {
            Action::Create {
                name,
                color,
                source,
            } => {
                let links = match source {
                    Source::Group => grouped,
                    Source::Window => window,
                };
                projects.insert(0, Project::new(&name, color, links)?);
            }
            Action::Edit(index, name, color, replace) => {
                let p = &mut projects[index];
                let links = match replace {
                    Some(Source::Group) => grouped,
                    Some(Source::Window) => window,
                    None => std::mem::take(&mut p.links),
                };
                *p = Project::new(&name, color, links)?;
            }
            Action::Delete(index) => {
                projects.remove(index);
                if projects.is_empty() {
                    fs::remove_file(file)?;
                    return Ok(());
                }
            }
            Action::Remove(index, link) => {
                projects[index].links.remove(link);
            }
            Action::Append(index) => {
                let url = tab.saved_link().ok_or("Não é possível salvar esta aba.")?;
                if !projects[index].links.contains(&url) {
                    projects[index].links.push(url);
                }
            }
            Action::Queue(index) => {
                self.open_work(&projects[index])?;
                return Ok(());
            }
            Action::Open(index, link) => {
                let url = &projects[index].links[link];
                if let Some(&at) = open.get(url.as_str()) {
                    return self.select(at);
                }
                return self.open_link(url.clone(), false);
            }
            _ => return Ok(()),
        }
        store(&file, &projects)
    }

    pub(super) fn adjust_panes(&mut self, i: usize, action: usize) -> Result<()> {
        let Some(other) = self.peer() else {
            return Ok(());
        };
        match action {
            0 => {
                let left = self.tabs[self.active].pane;
                let right = self.tabs[other].pane;
                self.tabs[self.active].pane = right;
                self.tabs[other].pane = left;
                if self.wide_pane.is_some() {
                    self.wide_pane = if self.wide_pane == left { right } else { left };
                }
            }
            1 => self.wide_pane = self.tabs[i].pane,
            2 => self.wide_pane = None,
            _ => return Ok(()),
        }
        self.render(false, true)
    }
}

#[cfg(feature = "dev-mcp")]
pub(super) fn verify(b: &mut Browser) -> Result<()> {
    if !b.testing || b.tabs.len() != 2 || b.active != 0 || b.tabs[1].queued.is_none() {
        return Err("Cenário de trabalho inválido.".into());
    }
    let file = path(b)?;
    if file.try_exists()? {
        return Err("O perfil de teste já contém um espaço de trabalho.".into());
    }
    let active = b.current().id;
    let queued = b.tabs[1].id;
    b.tab_action(1, 96)?;
    crate::favorites::verify_background(b, 0)?;
    if b.current().id != active
        || !b.tabs[0].pinned
        || b.tabs[0].id != queued
        || !b.shell.tab_matches(0, &b.tabs[0])
        || b.tabs[0].view.is_some()
    {
        return Err("Falha ao fixar e favoritar a aba em espera.".into());
    }
    let links = collect_links(&b.tabs, None);
    store(&file, &[Project::new("Pesquisa", 4, links.clone())?])?;
    if b.open_work(&load(&file)?[0])? != 0 {
        return Err("Link repetido ao abrir o espaço.".into());
    }
    b.tab_action(0, 96)?;
    if b.tabs[0].pinned {
        return Err("Falha ao desafixar a aba.".into());
    }
    b.close(0)?;
    if b.open_work(&load(&file)?[0])? != 1
        || b.current().id != active
        || b.tabs[1].view.is_some()
        || b.tabs[1].queued.as_ref() != links.first()
        || b.tabs[1]
            .group
            .as_ref()
            .is_none_or(|g| g.name != "Pesquisa" || g.color != 4)
    {
        return Err("O espaço não voltou em espera.".into());
    }
    b.tab_action(1, 74)?;
    fs::remove_file(file)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn workspace_filters_private_and_duplicate_links_and_keeps_group_order() -> Result<()> {
        let mut tabs: Vec<_> = (1..=6).map(|id| Tab::new(id, 0, id == 2)).collect();
        let group = tabs::Group::new(3, "Design", 0, true)?;
        for (i, tab) in tabs.iter_mut().enumerate() {
            tab.queued = Some(Url::parse(&format!("https://example.org/{i}"))?);
            if i < 4 {
                tab.group = Some(group.clone());
            }
        }
        tabs[3].queued = tabs[0].queued.clone();
        tabs[5].interrupted = true;
        let links = collect_links(&tabs, Some(3));
        assert_eq!(
            links.iter().map(Url::path).collect::<Vec<_>>(),
            ["/0", "/2"]
        );
        assert_eq!(collect_links(&tabs, None).len(), 3);
        let missing = missing_links(&tabs[..2], links)?;
        assert_eq!(missing.len(), 1);
        assert_eq!(missing[0].path(), "/2");
        Ok(())
    }

    #[test]
    fn reopening_counts_loading_tabs_but_never_private_visits() -> Result<()> {
        let mut loading = Tab::new(1, 0, false);
        loading.url = "https://example.org/ready".into();
        loading.loading = true;
        let mut private = Tab::new(2, 0, true);
        private.url = "https://example.org/private".into();
        let links = vec![Url::parse(&loading.url)?, Url::parse(&private.url)?];
        let missing = missing_links(&[loading, private], links)?;
        assert_eq!(
            missing.iter().map(Url::path).collect::<Vec<_>>(),
            ["/private"]
        );
        Ok(())
    }

    #[test]
    fn opening_a_project_link_prefers_a_loaded_public_tab_over_a_queued_copy() -> Result<()> {
        let url = Url::parse("https://example.org/tasks?user=1")?;
        let mut private = Tab::new(1, 0, true);
        private.url = url.to_string();
        let mut queued = Tab::new(2, 0, false);
        queued.queued = Some(url.clone());
        let mut loaded = Tab::new(3, 0, false);
        loaded.url = url.to_string();
        let mut tabs = [private, queued, loaded];
        assert_eq!(open_tabs(&tabs[..1]).get(url.as_str()), None);
        assert_eq!(open_tabs(&tabs[..2])[url.as_str()], 1);
        assert_eq!(open_tabs(&tabs)[url.as_str()], 2);
        tabs.swap(1, 2);
        let open = open_tabs(&tabs);
        assert_eq!(open[url.as_str()], 1);
        assert!(!open.contains_key("https://example.org/tasks?user=2"));
        Ok(())
    }

    #[test]
    fn refuses_partial_restore_when_no_slots_remain() -> Result<()> {
        let tabs: Vec<_> = (1..=127).map(|id| Tab::new(id, 0, false)).collect();
        let links = vec![
            Url::parse("https://a.example/")?,
            Url::parse("https://b.example/")?,
        ];
        assert!(missing_links(&tabs, links).is_err());
        Ok(())
    }

    #[test]
    fn named_projects_read_legacy_file_without_rewriting_until_saved() -> Result<()> {
        let file = std::env::temp_dir().join(format!(
            "vh-work-{:032x}",
            u128::from(windows::core::GUID::new()?)
        ));
        let url = Url::parse("https://example.org/old")?;
        session::save_encrypted(&file, &mut serde_json::to_vec(&[url.as_str()])?)?;
        let old = fs::read(&file)?;
        let mut projects = load(&file)?;
        assert_eq!(projects[0].links, [url]);
        assert_eq!(fs::read(&file)?, old);
        projects.push(Project::new(
            "Revisão",
            4,
            vec![Url::parse("https://example.net/a")?],
        )?);
        store(&file, &projects)?;
        assert_eq!(load(&file)?, projects);
        assert!(!String::from_utf8_lossy(&fs::read(&file)?).contains("Revisão"));
        projects[1].name = projects[0].name.to_lowercase();
        assert!(store(&file, &projects).is_err());
        assert_eq!(load(&file)?[1].name, "Revisão");
        fs::remove_file(file)?;
        Ok(())
    }

    #[test]
    fn project_requires_a_valid_group_and_at_least_one_link() -> Result<()> {
        let links = vec![Url::parse("https://example.org/")?];
        for name in ["", " \t", "bad\nname", &"🚀".repeat(17)] {
            assert!(Project::new(name, 0, links.clone()).is_err());
        }
        assert!(Project::new("Teste", 6, links).is_err());
        assert!(Project::new("Teste", 0, vec![]).is_err());
        Ok(())
    }

    #[test]
    fn encrypted_workspace_round_trips_and_rejects_invalid_links() -> Result<()> {
        let file = std::env::temp_dir().join(format!(
            "vh-work-{:032x}",
            u128::from(windows::core::GUID::new()?)
        ));
        let links = [Url::parse("https://example.org/project?private-query")?];
        store(&file, &[Project::new("Trabalho", 0, links.to_vec())?])?;
        assert!(!String::from_utf8_lossy(&fs::read(&file)?).contains("private-query"));
        assert_eq!(load(&file)?[0].links, links);
        for invalid in [
            vec![],
            vec!["file:///test"],
            vec!["https://u:p@host/"],
            vec!["https://a.example/"; 129],
        ] {
            session::save_encrypted(&file, &mut serde_json::to_vec(&invalid)?)?;
            assert!(load(&file).is_err());
        }
        fs::remove_file(file)?;
        Ok(())
    }
}
