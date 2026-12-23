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

    pub(super) fn use_buffer_queue(&self) -> bool {
        // A hosted site and a full window use the same user data folder.
        // A different command line while the previous environment is retiring
        // fails WebView2 creation with ERROR_INVALID_STATE. Apply changes on restart.
        *self.buffer_queue.get_or_init(|| {
            graphics_available()
                && self
                    .graphics_preference()
                    .is_some_and(|file| matches!(file.try_exists(), Ok(false)))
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
        let graphics_action = items.len() + 1;
        if let Some(path) = &preference {
            items.push(
                Choice::new(
                    "Economizar memória de vídeo",
                    "Experimental · Reinicie o navegador e os apps de sites.",
                )
                .detail()
                .divider()
                .checked(!path.try_exists()?),
            );
        }
        match choices(&items)? {
            action if action == graphics_action => {
                let path = preference.ok_or("Opção gráfica indisponível.")?;
                if path.try_exists()? {
                    let metadata = path.symlink_metadata()?;
                    if !metadata.is_file() || metadata.len() != 0 {
                        return Err("Preferência gráfica inválida.".into());
                    }
                    std::fs::remove_file(path)?;
                } else {
                    std::fs::create_dir_all(path.parent().ok_or("Perfil indisponível.")?)?;
                    std::fs::File::create_new(path)?;
                }
                Ok(())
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
    use super::tested_compositor;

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
