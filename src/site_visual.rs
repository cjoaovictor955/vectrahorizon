use crate::{
    Browser, Panel, Result,
    native::{self, Choice},
};
use std::cell::Cell;
use webview2_com::Microsoft::Web::WebView2::Win32::ICoreWebView2;
use windows::core::HSTRING;
use wry::WebViewExtWindows;

#[derive(Clone, Copy, Default, Debug, PartialEq, Eq)]
#[repr(u8)]
pub(crate) enum Modern {
    #[default]
    Off = 0,
    Manual = 1,
    Automatic = 2,
    // Per-tab only. The v1 preferences store values 0 through 2.
    Reading = 3,
}

#[derive(Clone, Copy, Default, Debug, PartialEq, Eq)]
pub(crate) struct Modes {
    pub(crate) dark: bool,
    pub(crate) modern: Modern,
}

thread_local! {
    static NEW_TABS: Cell<Modes> = const { Cell::new(Modes { dark:false, modern:Modern::Off }) };
}

#[cfg(any(test, not(feature = "dev-mcp")))]
mod prefs {
    use super::{Modern, Modes};
    use crate::{Result, session};
    use std::{
        fs,
        io::{ErrorKind, Read},
        path::Path,
    };

    pub(super) const FILE: &str = "site-visual-v1.bin";

    pub(super) fn read(dir: &Path) -> Result<Modes> {
        let file = match fs::File::open(dir.join(FILE)) {
            Err(err) if err.kind() == ErrorKind::NotFound => return Ok(Modes::default()),
            other => other?,
        };
        let mut data = Vec::new();
        file.take(4097).read_to_end(&mut data)?;
        if !data.is_empty()
            && data.len() <= 4096
            && let [b'V', b'A', 1, dark @ 0..=1, modern @ 0..=2] =
                session::protect(&mut data, false)?[..]
        {
            return Ok(Modes {
                dark: dark == 1,
                modern: match modern {
                    0 => Modern::Off,
                    1 => Modern::Manual,
                    _ => Modern::Automatic,
                },
            });
        }
        Err("Preferências de visual inválidas.".into())
    }

    pub(super) fn save(dir: &Path, value: Modes) -> Result<()> {
        if value.modern == Modern::Reading {
            return Err("O ajuste de leitura vale só para a aba atual.".into());
        }
        fs::create_dir_all(dir)?;
        session::save_encrypted(
            &dir.join(FILE),
            &mut [b'V', b'A', 1, value.dark.into(), value.modern as u8],
        )
    }
}

#[cfg(not(feature = "dev-mcp"))]
pub(crate) fn initialize(dir: &std::path::Path) {
    NEW_TABS.set(prefs::read(dir).unwrap_or_else(|_| {
        native::error("Não foi possível ler o visual dos sites. As abas usarão o visual original.");
        Modes::default()
    }));
}

impl Modes {
    pub(crate) fn initial(private: bool) -> Self {
        if private {
            Self::default()
        } else {
            NEW_TABS.get()
        }
    }

    pub(crate) fn enabled(self) -> bool {
        self.dark || self.modern != Modern::Off
    }

    pub(crate) fn on_document(self, core: &ICoreWebView2) -> windows::core::Result<()> {
        self.transition(Self::default(), core)
    }

    // No user content crosses this boundary. Submit both changes as one task
    // so restoring a page doesn't paint an intermediate style.
    fn transition(self, previous: Self, core: &ICoreWebView2) -> windows::core::Result<()> {
        let mut js = String::new();
        if previous.modern != self.modern {
            js.push_str(include_str!("site_modern.js"));
            js.push_str(match self.modern {
                Modern::Off => "(false);\n",
                Modern::Manual => "(true);\n",
                Modern::Automatic => "(true,true);\n",
                Modern::Reading => "(true,'reading');\n",
            });
        }
        if previous.dark != self.dark {
            js.push_str(include_str!("site_dark.js"));
            js.push_str(if self.dark { "(true);\n" } else { "(false);\n" });
        }
        if !js.is_empty() {
            // SAFETY: the WebView lives on the calling STA. No callback retained.
            unsafe {
                core.ExecuteScript(&HSTRING::from(js), None)?;
            }
        }
        Ok(())
    }
}

impl Browser {
    pub(super) fn visual_menu(&mut self) -> Result<()> {
        let private = self.current().private;
        let modes = self.current().page.visual.get();
        let can_save = !private && self.site.is_none() && modes.modern != Modern::Reading;
        let hint = if private {
            "Só nesta aba privada"
        } else if self.current().reader.is_some() {
            "Aplicado ao voltar ao site completo"
        } else if self.current().home() {
            "Aplicado ao abrir um site nesta aba"
        } else {
            "Nesta aba, sem recarregar a página"
        };
        let mut rows = vec![
            Choice::heading("Visual dos sites", hint),
            Choice::new(
                "Escuro forçado",
                "Escurece páginas claras sem inverter fotos",
            )
            .detail()
            .checked(modes.dark),
            Choice::new(
                "Modo Moderno · Automático",
                "Detecta sites antigos e caixas de entrada",
            )
            .detail()
            .checked(modes.modern == Modern::Automatic),
            Choice::new(
                "Modo Moderno · Manual",
                "Atualiza o visual em páginas compatíveis",
            )
            .detail()
            .checked(modes.modern == Modern::Manual),
            Choice::new(
                "Modo Moderno · Leitura",
                "Espaça e amplia parágrafos só nesta aba",
            )
            .detail()
            .checked(modes.modern == Modern::Reading),
            Choice::new("Visual original", "Desativa os dois modos")
                .detail()
                .checked(!modes.enabled()),
        ];
        if can_save {
            rows.push(
                Choice::new(
                    "Usar em novas abas",
                    "Salva esta combinação para abas comuns",
                )
                .detail()
                .divider()
                .checked(NEW_TABS.get() == modes),
            );
        }
        let next = match native::choices(&rows)? {
            2 => Modes {
                dark: !modes.dark,
                ..modes
            },
            choice @ 3..=5 => {
                let selected = match choice {
                    3 => Modern::Automatic,
                    4 => Modern::Manual,
                    _ => Modern::Reading,
                };
                Modes {
                    modern: if modes.modern == selected {
                        Modern::Off
                    } else {
                        selected
                    },
                    ..modes
                }
            }
            6 => Modes::default(),
            7 if can_save => {
                #[cfg(not(feature = "dev-mcp"))]
                prefs::save(&crate::storage()?, modes)?;
                NEW_TABS.set(modes);
                modes
            }
            _ => return Ok(()),
        };
        self.set_visual(next)?;
        self.panel = Panel::Page;
        self.render(false, true)
    }

    pub(crate) fn set_visual(&self, next: Modes) -> Result<()> {
        let tab = self.current();
        if !tab.interrupted
            && tab.page.has_document()
            && let Some(view) = &tab.view
        {
            next.transition(tab.page.visual.get(), &view.webview())?;
        }
        tab.page.visual.set(next);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn initial_style_is_a_snapshot_and_private_tabs_ignore_the_default() {
        let both = Modes {
            dark: true,
            modern: Modern::Automatic,
        };
        let old = NEW_TABS.replace(both);
        let ordinary = crate::Tab::new(1, 0, false);
        let private = crate::Tab::new(2, 0, true);
        NEW_TABS.set(old);
        assert_eq!(ordinary.page.visual.get(), both);
        assert!(!private.page.visual.get().enabled());
    }

    #[test]
    fn default_round_trip_is_bounded_and_rejects_corruption() -> Result<()> {
        let path = std::env::temp_dir().join(format!(
            "vh-visual-{}",
            windows::core::GUID::new()?.to_u128()
        ));
        std::fs::create_dir(&path)?;
        let file = path.join(prefs::FILE);
        assert_eq!(prefs::read(&path)?, Modes::default());
        for dark in [false, true] {
            for modern in [Modern::Off, Modern::Manual, Modern::Automatic] {
                let choice = Modes { dark, modern };
                prefs::save(&path, choice)?;
                assert_eq!(prefs::read(&path)?, choice);
            }
        }
        let previous = prefs::read(&path)?;
        let reading = Modes {
            modern: Modern::Reading,
            ..previous
        };
        assert!(prefs::save(&path, reading).is_err());
        assert_eq!(prefs::read(&path)?, previous);
        std::fs::write(&file, [1; 4097])?;
        assert!(prefs::read(&path).is_err());
        std::fs::write(&file, [1; 32])?;
        assert!(prefs::read(&path).is_err());
        std::fs::remove_file(file)?;
        std::fs::remove_dir(path)?;
        Ok(())
    }
}
