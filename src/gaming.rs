//! Explicit, transient game focus. No process watcher or changes to Windows.
use crate::{
    Browser, Panel, Result, Tab,
    audio::Mix,
    native::{Choice, choices},
};
use std::time::Duration;

// This Chromium setting is experimental. Restrict it to the tested WebView2
// branch, never opting an unknown runtime or an isolated session into it.
fn tested_compositor(version: &str) -> bool {
    version
        .strip_prefix("159.0.4402.")
        .is_some_and(|patch| !patch.is_empty() && patch.bytes().all(|b| b.is_ascii_digit()))
}

fn graphics_available() -> bool {
    std::env::var_os("VECTRA_SYSTEM_COMPOSITOR").is_none()
        && wry::webview_version().is_ok_and(|version| tested_compositor(&version))
}

// Both switches are environment-wide. Do not change the command line when
// the last ordinary view closes and reopens in the same browser process.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Graphics {
    System,
    Queue,
    Compact,
}

const COMPACT: &str = "vectra-webgl-2x";

fn marker_enabled(path: &std::path::Path) -> std::io::Result<bool> {
    match path.symlink_metadata() {
        Ok(meta) if meta.is_file() && meta.len() == 0 => Ok(true),
        Ok(_) => Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            "Preferência gráfica inválida.",
        )),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(e) => Err(e),
    }
}

impl Graphics {
    fn read(path: &std::path::Path) -> Self {
        // An opt-out, an unreadable preference or a foreign file must never
        // enable the lower sample count.
        if !matches!(marker_enabled(path), Ok(false)) {
            Self::System
        } else if marker_enabled(&path.with_file_name(COMPACT)).unwrap_or(false) {
            Self::Compact
        } else {
            Self::Queue
        }
    }

    pub(super) fn arguments(self) -> Option<&'static str> {
        match self {
            Self::System => None,
            Self::Queue => Some("--enable-features=BufferQueue"),
            Self::Compact => Some("--enable-features=BufferQueue --webgl-msaa-sample-count=2"),
        }
    }
}

// A bad marker must not disable unrelated game and sound controls.
fn graphics_choices(items: &mut Vec<Choice>, path: &std::path::Path) -> [Option<usize>; 2] {
    let mut actions = [None; 2];
    let title = "Economizar memória de vídeo";
    let hint = "Preferência inválida ou inacessível.";
    let Ok(system) = marker_enabled(path) else {
        items.push(Choice::heading(title, hint));
        return actions;
    };
    items.push(
        Choice::new(
            title,
            "Experimental · Reinicie o navegador e os apps de sites.",
        )
        .detail()
        .divider()
        .checked(!system),
    );
    actions[0] = Some(items.len());
    if !system {
        let name = "Reduzir suavização do WebGL";
        match marker_enabled(&path.with_file_name(COMPACT)) {
            Ok(enabled) => {
                items.push(
                    Choice::new(name, "Pode serrilhar bordas. Reinicie navegador e apps.")
                        .detail()
                        .checked(enabled),
                );
                actions[1] = Some(items.len());
            }
            Err(_) => items.push(Choice::heading(name, hint)),
        }
    }
    actions
}

fn toggle_graphics(path: &std::path::Path) -> Result<()> {
    if marker_enabled(path)? {
        std::fs::remove_file(path)?;
    } else {
        std::fs::create_dir_all(path.parent().ok_or("Perfil indisponível.")?)?;
        std::fs::File::create_new(path)?;
    }
    Ok(())
}

pub(super) fn sleep_at(idle: Duration, external: bool) -> Duration {
    idle + Duration::from_millis(if external { 250 } else { 500 })
}

impl Tab {
    pub(super) fn meter(&mut self, enabled: bool) -> Result<()> {
        if let Some(v) = &self.view
            && !self.interrupted
        {
            v.evaluate_script(if enabled {
                include_str!("frame_meter.js")
            } else {
                "window.dispatchEvent(new Event('vectrahorizon-stop-meter'))"
            })?;
        }
        self.frame_meter = enabled;
        Ok(())
    }
    pub(super) fn leave_game(&mut self) -> Result<()> {
        self.game = false;
        if self.frame_meter {
            self.meter(false)?;
        }
        Ok(())
    }
}

impl Browser {
    fn graphics_preference(&self) -> Option<std::path::PathBuf> {
        Some(self.ctx.data_directory()?.join("vectra-system-compositor"))
    }

    pub(super) fn graphics(&self) -> Graphics {
        // A hosted site and a full window use the same user data folder.
        // A different command line while the previous environment is retiring
        // fails WebView2 creation with ERROR_INVALID_STATE. Apply changes on restart.
        *self.graphics.get_or_init(|| {
            self.graphics_preference()
                .filter(|_| graphics_available())
                .map_or(Graphics::System, |path| Graphics::read(&path))
        })
    }

    pub(super) fn external_play(&self) -> bool {
        self.external_game && self.minimized.is_some()
    }

    pub(super) fn stop_game(&mut self) -> Result<()> {
        self.external_game = false;
        self.tabs[self.active].leave_game()
    }

    pub(super) fn play_here(&mut self, index: usize, meter: bool) -> Result<()> {
        if !self.tabs[index].can_pair() || self.current().private {
            return Ok(());
        }
        self.end_split();
        self.foreground(index)?;
        let t = &mut self.tabs[index];
        t.wake()?;
        t.game = true;
        self.render(true, true)?;
        if self.tabs[index].frame_meter != meter {
            self.tabs[index].meter(meter)?;
        }
        Ok(())
    }

    pub(super) fn play_outside(&mut self) -> Result<()> {
        self.stop_game()?;
        self.end_split();
        self.tabs[self.active].reset_standby();
        self.external_game = true;
        self.window.set_minimized(true);
        self.window_changed()
    }

    pub(super) fn game_menu(&mut self, i: usize) -> Result<()> {
        if self.current().private
            || self.site.is_some()
            || self.shell.locked()
            || self.panel != Panel::Page
            || self.tabs[i].private
        {
            return Ok(());
        }
        let t = &self.tabs[i];
        let mut items = vec![
            Choice::heading("Modo Jogo", "Áudio e downloads continuam ativos."),
            Choice::new(
                "Jogar fora do navegador",
                "Minimiza até você voltar. Sites leves podem recarregar.",
            )
            .detail(),
        ];
        if t.can_pair() {
            items.extend([
                Choice::new(
                    if t.game {
                        "Encerrar foco de jogo"
                    } else {
                        "Jogar nesta aba"
                    },
                    "Suspende outras abas. Páginas leves podem recarregar.",
                )
                .detail()
                .divider()
                .checked(t.game),
                Choice::new(
                    "Foco com medidor de quadros",
                    "FPS da página e tempo médio por quadro",
                )
                .detail()
                .checked(t.frame_meter),
                Choice::new("Ouvir só esta aba", "Até desmarcar")
                    .divider()
                    .checked(t.mix == Mix::Solo),
                Choice::new("Volume da aba", &format!("{}%", t.volume)),
            ]);
            if i == self.active {
                items.push(Choice::new("Capturar tela", ""));
            }
        } else {
            items.push(Choice::heading(
                "Para jogar aqui",
                "Abra o jogo em uma página comum.",
            ));
        }
        let preference = self.graphics_preference().filter(|_| graphics_available());
        let actions = preference
            .as_deref()
            .map(|path| graphics_choices(&mut items, path));
        match choices(&items)? {
            action if actions.is_some_and(|a| a.contains(&Some(action))) => {
                let path = preference.ok_or("Opção gráfica indisponível.")?;
                if actions.is_some_and(|a| a[0] == Some(action)) {
                    toggle_graphics(&path)
                } else {
                    toggle_graphics(&path.with_file_name(COMPACT))
                }
            }
            2 => self.play_outside(),
            3 if t.game => {
                self.stop_game()?;
                self.render(false, true)
            }
            3 if t.can_pair() => self.play_here(i, false),
            4 => self.play_here(i, !t.frame_meter),
            5 => self.toggle_solo(i),
            6 => self.choose_volume(i),
            7 => self.command(87),
            _ => Ok(()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{COMPACT, Graphics, tested_compositor, toggle_graphics};

    #[test]
    fn reduced_samples_need_opt_in_and_respect_the_system_compositor() {
        let dir = std::env::temp_dir().join(format!(
            "vh-graphics-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        std::fs::create_dir(&dir).unwrap();
        let path = dir.join("system");
        let compact = dir.join(COMPACT);
        assert_eq!(Graphics::read(&path), Graphics::Queue);
        assert!(!Graphics::Queue.arguments().unwrap().contains("msaa"));
        toggle_graphics(&compact).unwrap();
        assert_eq!(Graphics::read(&path), Graphics::Compact);
        assert!(
            Graphics::Compact
                .arguments()
                .unwrap()
                .contains("msaa-sample-count=2")
        );
        toggle_graphics(&path).unwrap();
        assert!(Graphics::read(&path).arguments().is_none());
        toggle_graphics(&path).unwrap();
        toggle_graphics(&compact).unwrap();
        assert_eq!(Graphics::read(&path), Graphics::Queue);
        std::fs::write(&compact, b"foreign").unwrap();
        assert_eq!(Graphics::read(&path), Graphics::Queue);
        assert!(toggle_graphics(&compact).is_err());
        let mut menu = vec![super::Choice::heading("Modo Jogo", "")];
        assert_eq!(super::graphics_choices(&mut menu, &path), [Some(2), None]);
        assert_eq!(menu.len(), 3);
        std::fs::create_dir(&path).unwrap();
        assert_eq!(super::graphics_choices(&mut menu, &path), [None, None]);
        assert_eq!(Graphics::read(&path), Graphics::System);
        std::fs::remove_dir(&path).unwrap();
        assert_eq!(std::fs::read(&compact).unwrap(), b"foreign");
        std::fs::remove_file(compact).unwrap();
        std::fs::remove_dir(dir).unwrap();
    }

    #[test]
    fn graphics_experiment_stays_on_validated_runtime_branch() {
        assert!(tested_compositor("159.0.4402.72"));
        for version in [
            "",
            "159.0.4402.",
            "159.0.4402.72 beta",
            "159.0.4403.1",
            "160.0.4402.72",
        ] {
            assert!(!tested_compositor(version));
        }
    }
}
