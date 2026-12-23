//! Only the UI thread mutates tabs, history, filters and the active renderer.
use super::*;
use crate::{Browser, Panel, Sleep, Tab, web};

impl Tab {
    // While reading, visible and loading describe the native article. The
    // covered controller stays hidden, but audio or a download can wake it.
    pub(crate) fn suspend_covered_site(&mut self) {
        if self.sleep == Sleep::Awake
            && self.reader.as_ref().is_some_and(|r| r.site.is_some())
            && self.controller_idle(false)
            && let Some(view) = &self.view
        {
            self.sleep = if web::suspend(view, self.id).is_ok() {
                Sleep::Pending
            } else {
                Sleep::Refused
            };
        }
    }

    pub(crate) fn can_read(&self) -> bool {
        !self.private
            && self.reader.is_none()
            && self.view.is_some()
            && !self.interrupted
            && !self.loading
            && !self.page.navigation.busy()
            && self.page.has_document()
            && Url::parse(&self.url).is_ok_and(|url| transport::allowed(&url))
    }

    // Restore the site's metadata before allowing the controller to paint.
    // A different destination (e.g. a link followed in the reader) needs a GET.
    fn leave_reader(&mut self, reader: &mut Reader) -> Option<Url> {
        self.visible = false;
        self.loading = self.page.navigation.busy();
        if let Some(site) = reader.site.take() {
            self.url = site.url;
            self.title = site.title;
        } else {
            self.url.clear();
            self.title = "Nova aba".into();
        }
        reader
            .url()
            .filter(|url| self.url != url.as_str() || !self.page.has_document())
            .cloned()
    }

    fn sync_reading(&mut self) {
        let Some(r) = &self.reader else { return };
        self.loading = r.loading();
        self.url = r.url().map_or_else(String::new, ToString::to_string);
        self.title = if let Some(page) = &r.page {
            page.doc.title.chars().take(100).collect::<String>().into()
        } else if let Some(url) = r.url() {
            url.host_str().unwrap_or("Leitura").into()
        } else {
            "Leitura".into()
        };
    }
    pub(crate) fn blocked(&self) -> u32 {
        self.reader
            .as_ref()
            .map_or_else(|| self.page.blocked(), |r| r.blocked())
    }
}

impl Browser {
    #[cfg(feature = "dev-mcp")]
    pub(crate) fn load_reader_fixture(&mut self) -> crate::Result<()> {
        if !self.testing || self.current().private || !self.current().home() {
            return Err("Cenário de leitura indisponível.".into());
        }
        let url = address("example.org/article")?;
        let body = format!(
            "<main><h1>Artigo</h1><p><a href='#fim'>Ir ao fim</a></p>{}<p id='fim'>Fim</p></main>",
            "<p>Texto</p>".repeat(100)
        );
        let doc = document::html(&url, &body, &AtomicBool::new(false))?;
        let tab = &mut self.tabs[self.active];
        let r = tab.reader.as_mut().ok_or("Leitor ausente.")?;
        // Finish before dispatch. No request leaves this offline fixture.
        r.navigate(url);
        r.display(doc);
        tab.sync_reading();
        self.render(true, true)
    }

    pub(crate) fn new_reader(&mut self) -> crate::Result<()> {
        if self.current().private {
            return Err("A leitura está disponível em abas comuns.".into());
        }
        if !self.current().home()
            || self.current().view.is_some()
            || self.current().reader.is_some()
        {
            self.add_mode(false)?;
        }
        let t = &mut self.tabs[self.active];
        t.reader = Some(Box::default());
        t.protected = false;
        t.sync_reading();
        self.panel = Panel::Page;
        self.render(true, true)
    }

    // Favorites may replace the article in the same tab. Navigate only once,
    // bypassing automatic routing even when the destination is Wikipedia.
    pub(super) fn exit_reader(&mut self, destination: Option<Url>) -> crate::Result<()> {
        let tab = &mut self.tabs[self.active];
        tab.wake()?;
        let mut reader = tab.reader.take().ok_or(INVALID)?;
        let article = tab.leave_reader(&mut reader);
        let Some(target) = destination.or(article) else {
            return self.render(true, true);
        };
        if let Err(error) = self.navigate_site(target) {
            if self.current().view.is_none() && !self.current().awaiting_profile {
                let tab = &mut self.tabs[self.active];
                tab.reader = Some(reader);
                tab.sync_reading();
            }
            self.render(true, true)?;
            return Err(error);
        }
        Ok(())
    }

    pub(crate) fn toggle_reader(&mut self) -> crate::Result<()> {
        if self.current().private || self.panel != Panel::Page || self.shell.locked() {
            return Ok(());
        }
        let tab = &mut self.tabs[self.active];
        if tab.reader.is_some() {
            return self.exit_reader(None);
        }
        if tab.home() && tab.view.is_none() && tab.parked.is_none() && tab.queued.is_none() {
            return self.new_reader();
        }
        if !tab.can_read() {
            return Err("Abra uma página HTTPS pública e aguarde o carregamento para ler.".into());
        }
        let url = Url::parse(&tab.url)?;
        self.end_solo_if_owner(self.active)?;
        let tab = &mut self.tabs[self.active];
        tab.reset_standby();
        let view = tab.view.as_ref().ok_or(INVALID)?;
        view.set_visible(false)?;
        tab.visible = false;
        tab.reader = Some(Box::new(Reader {
            site: Some(CoveredSite {
                url: std::mem::take(&mut tab.url),
                title: tab.title.clone(),
            }),
            ..Reader::default()
        }));
        tab.suspend_covered_site();
        self.read_url(url)
    }

    pub(crate) fn read_url(&mut self, url: Url) -> crate::Result<()> {
        if self.current().private || !transport::allowed(&url) {
            return Err(INVALID.into());
        }
        let tab = &mut self.tabs[self.active];
        tab.reader.as_mut().ok_or(INVALID)?.navigate(url);
        tab.clear_pending_address();
        self.update_reader()
    }

    pub(crate) fn read_link(&mut self, link: LinkAction) -> crate::Result<()> {
        let tab = self.current();
        if tab.id == link.tab
            && !tab.private
            && self.panel == Panel::Page
            && !self.shell.locked()
            && let Some(reader) = &tab.reader
            && reader.generation == link.generation
            && let Some(url) = reader
                .page
                .as_ref()
                .and_then(|p| p.doc.urls.get(link.index))
        {
            if !link.background {
                return self.read_url(url.clone());
            }
            return self.background_reader(reader.branch(url.clone()));
        }
        Ok(())
    }

    pub(crate) fn link_menu(
        &mut self,
        id: u64,
        source: &str,
        target: &str,
        mode: crate::web::LinkMode,
    ) -> crate::Result<()> {
        let tab = self.current();
        if tab.id != id
            || tab.private
            || tab.reader.is_some()
            || tab.interrupted
            || tab.view.is_none()
            || tab.url != source
            || self.panel != Panel::Page
            || self.shell.locked()
        {
            return Ok(());
        }
        match mode {
            crate::web::LinkMode::Later => self.queue_tab(target, false),
            crate::web::LinkMode::Read => {
                let mut reader = Reader::default();
                reader.navigate(address(target)?);
                self.background_reader(reader)
            }
        }
    }

    fn background_reader(&mut self, reader: Reader) -> crate::Result<()> {
        if reader.loading() {
            self.filters.load()?;
        }
        let i = self.append_tab(false)?;
        self.tabs[i].reader = Some(Box::new(reader));
        self.tabs[i].sync_reading();
        self.dispatch_readers();
        self.render(false, false)
    }

    pub(crate) fn reader_command(&mut self, cmd: i32) -> crate::Result<()> {
        if let Some(r) = &mut self.tabs[self.active].reader {
            match cmd {
                3 => r.go(-1),
                4 => r.go(1),
                5 if r.url().is_some() => {
                    r.save_position();
                    r.begin()
                }
                12 if r.loading() => r.fail("Leitura interrompida."),
                _ => return Ok(()),
            }
        }
        self.update_reader()
    }

    fn update_reader(&mut self) -> crate::Result<()> {
        self.panel = Panel::Page;
        // An anchor or same-document history entry needs no network policy.
        // A request, including a reload after native rest, must wait for it.
        if let Some(r) = &mut self.tabs[self.active].reader
            && r.loading()
            && let Err(error) = self.filters.load()
        {
            r.fail("Os filtros não estão disponíveis.");
            self.tabs[self.active].sync_reading();
            self.render(true, true)?;
            return Err(error);
        }
        self.tabs[self.active].sync_reading();
        self.dispatch_readers();
        self.render(true, true)
    }

    pub(crate) fn readers_failed(&mut self) {
        for tab in &mut self.tabs {
            if let Some(r) = &mut tab.reader
                && r.loading()
            {
                r.fail("Os filtros não estão disponíveis.");
                tab.sync_reading();
            }
        }
    }

    pub(crate) fn dispatch_readers(&mut self) {
        if !self.filters.ready() {
            return;
        }
        // No thread per idle tab. A queued request occupies only its tab's
        // pending slot, so navigating again also replaces queued work.
        for index in
            std::iter::once(self.active).chain((0..self.tabs.len()).filter(|&i| i != self.active))
        {
            if self.reader_loader.busy >= MAX_WORKERS {
                break;
            }
            let tab = &mut self.tabs[index];
            let Some(r) = &mut tab.reader else { continue };
            let Some(job) = r.pending.as_mut().filter(|j| !j.dispatched) else {
                continue;
            };
            // The offline dev harness must never allow WinHTTP to contact
            // external sites, even if a private/menu regression queues work.
            #[cfg(feature = "dev-mcp")]
            if self.testing || self.ai {
                r.fail("Rede externa desativada no autoteste.");
                tab.sync_reading();
                continue;
            }
            let current = &mut r.history[r.cursor].url;
            if job.started.elapsed() > Duration::from_secs(35) {
                r.fail("Tempo esgotado na fila de leitura.");
            } else if let Some(url) = self.filters.reader_url(current).filter(transport::allowed) {
                *current = url;
                if self
                    .reader_loader
                    .launch(tab.id, job, current.clone(), self.dns.provider)
                    .is_err()
                {
                    r.fail("Não foi possível iniciar a leitura.");
                }
            } else {
                r.fail(BLOCKED);
            }
            tab.sync_reading();
        }
    }

    pub(crate) fn reader_done(&mut self, reply: Completion) -> crate::Result<()> {
        self.reader_loader.busy = self.reader_loader.busy.saturating_sub(1);
        let old = self
            .current()
            .reader
            .as_ref()
            .map(|_| self.current().url.clone());
        if let Some(tab) = self.tabs.iter_mut().find(|t| t.id == reply.tab)
            && let Some(r) = &mut tab.reader
        {
            r.accept(reply);
            tab.sync_reading();
        }
        self.dispatch_readers();
        // Navigation can finish while another tab is being edited.
        self.render(
            old.is_some_and(|url| self.current().url != url) && !self.shell.editing(),
            false,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn returning_to_the_same_document_cancels_the_reader_without_another_get() {
        let mut tab = Tab::new(1, 0, false);
        let url = address("example.org/blog/one").unwrap();
        tab.page.commit(url.as_str());
        let mut reader = Reader {
            site: Some(CoveredSite {
                url: url.to_string(),
                title: "Site".into(),
            }),
            ..Reader::default()
        };
        reader.navigate(url);
        let cancel = reader.pending.as_ref().unwrap().cancel.clone();
        assert_eq!(tab.leave_reader(&mut reader), None);
        drop(reader);
        assert!(cancel.load(Ordering::Relaxed));
        assert_eq!(tab.title.as_ref(), "Site");
    }

    #[test]
    fn following_a_link_in_reading_mode_changes_the_full_site_destination() {
        let mut tab = Tab::new(2, 0, false);
        let old = address("example.org/blog/one").unwrap();
        let next = address("example.org/blog/two").unwrap();
        tab.page.commit(old.as_str());
        let mut reader = Reader {
            site: Some(CoveredSite {
                url: old.to_string(),
                title: "Site".into(),
            }),
            ..Reader::default()
        };
        reader.navigate(old.clone());
        reader.navigate(next.clone());
        assert_eq!(tab.leave_reader(&mut reader), Some(next));
        // The displayed WebView URL changes only when navigation commits.
        assert_eq!(tab.url, old.as_str());
    }
}
