//! Only isolated private tabs use this transport. No route, adapter or
//! proxy preference is written to Windows. The tab owns the relay lifetime.
use crate::{
    Browser,
    native::{Choice, choices},
    warp,
};
use std::{
    io::{Error, ErrorKind, Result},
    net::Ipv4Addr,
};
use tokio::{
    io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt},
    net::TcpStream,
};

#[cfg(not(feature = "dev-mcp"))]
mod setup;
pub(crate) mod tor;

#[derive(Clone, Default)]
pub(crate) enum Route {
    #[default]
    Direct,
    Warp,
    Tor(tor::Session),
}

impl Route {
    pub(crate) fn active(&self) -> bool {
        !matches!(self, Self::Direct)
    }
    pub(crate) fn tor(&self) -> Option<&tor::Session> {
        if let Self::Tor(session) = self {
            Some(session)
        } else {
            None
        }
    }
}

pub(super) const TRACE: &str = "https://www.cloudflare.com/cdn-cgi/trace";

#[derive(Debug, PartialEq, Eq)]
enum WarpAction {
    Verify,
    Reconnect,
    Close,
}

fn warp_action(local: bool, row: usize) -> Option<WarpAction> {
    match row {
        2 if local => Some(WarpAction::Verify),
        3 => Some(WarpAction::Reconnect),
        4 => Some(WarpAction::Close),
        _ => None,
    }
}

impl Browser {
    pub(super) fn open_tor(&mut self) -> crate::Result<()> {
        #[cfg(feature = "dev-mcp")]
        if self.ai || (self.testing && !self.online_test) {
            return Err("Tor indisponível neste teste.".into());
        }
        if self.tabs.len() >= 128 {
            return Err("Limite de 128 abas atingido.".into());
        }
        let session = match self
            .tabs
            .iter()
            .filter_map(|t| t.vpn.tor())
            .find(|s| s.status() != tor::Status::Failed)
        {
            Some(s) => s.clone(),
            None => {
                let base = self.ctx.data_directory().ok_or("Perfil indisponível.")?;
                #[cfg(not(feature = "dev-mcp"))]
                let base = base.parent().ok_or("Perfil indisponível.")?;
                tor::Session::start(base.join("Tor"))?
            }
        };
        let i = self.append_tab(true)?;
        self.tabs[i].vpn = Route::Tor(session);
        self.select(i)
    }

    fn tor_menu(&mut self, status: tor::Status) -> crate::Result<()> {
        let label = match status {
            tor::Status::Preparing => "Preparando o circuito…",
            tor::Status::Ready => "Tor inicializado · verifique a saída",
            tor::Status::Failed => "Sem conexão · tráfego bloqueado",
        };
        let check = status == tor::Status::Ready;
        let action = if check {
            Choice::new(
                "Verificar conexão",
                if self.current().home() {
                    "Consultar o Projeto Tor nesta aba"
                } else {
                    "Verificar só a nova aba de teste"
                },
            )
            .detail()
        } else if status == tor::Status::Failed {
            Choice::new("Tentar em nova aba", "Sem repetir a navegação anterior").detail()
        } else {
            Choice::heading(
                "A primeira conexão pode demorar",
                "Você pode continuar em outra aba",
            )
        };
        match choices(&[
            Choice::heading("VectraVPN · Tor", label),
            action,
            Choice::heading(
                "Só nesta aba e nas que ela abrir",
                "Sites ainda podem identificar você",
            ),
            Choice::new("Fechar esta aba", ""),
        ])? {
            2 if check && self.current().home() => self.navigate(tor::CHECK),
            2 if check => self.open_link(url::Url::parse(tor::CHECK)?, true),
            2 if status == tor::Status::Failed => self.open_tor(),
            4 => self.close(self.active),
            _ => Ok(()),
        }
    }
    pub(super) fn vpn_menu(&mut self) -> crate::Result<()> {
        #[cfg(feature = "dev-mcp")]
        if self.ai {
            return Err("VectraVPN indisponível no modo IA.".into());
        }
        if let Some(tor) = self.current().vpn.tor() {
            return self.tor_menu(tor.status());
        }
        if self.connecting {
            choices(&[
                Choice::heading("Preparando a VectraVPN", "Você pode continuar navegando"),
                Choice::new("Entendi", ""),
            ])?;
            return Ok(());
        }
        if let Some((id, _)) = self.vpn_ready
            && let Some(index) = self.tabs.iter().position(|t| t.id == id)
        {
            return self.select(index);
        }
        let active = self.current().vpn.active();
        if active {
            // The local listener cannot confirm the exit of a request.
            let local = warp::check().is_ok();
            let (status, verify) = if local {
                (
                    "Proxy local detectado · teste a saída",
                    Choice::new("Verificar conexão", "Consultar a Cloudflare em nova aba").detail(),
                )
            } else {
                (
                    "Proxy local não confirmado",
                    Choice::heading("Verificação indisponível", "Reconecte para testar a saída"),
                )
            };
            let row = choices(&[
                Choice::heading("VectraVPN · WARP", status),
                verify,
                Choice::new("Reconectar", "Sem recarregar a página").detail(),
                Choice::new("Fechar esta aba", "Mantém as outras abas").detail(),
            ])?;
            match warp_action(local, row) {
                Some(WarpAction::Verify) => return self.open_link(url::Url::parse(TRACE)?, true),
                Some(WarpAction::Reconnect) => {}
                Some(WarpAction::Close) => return self.close(self.active),
                None => return Ok(()),
            }
        } else if !warp::cli()?.is_file() {
            #[cfg(feature = "dev-mcp")]
            return Err("O WARP ainda não está instalado.".into());
            #[cfg(not(feature = "dev-mcp"))]
            {
                if self.current().private {
                    return Err("Prepare a VPN pela primeira vez em uma aba comum.".into());
                }
                if !setup::consent(self) {
                    return Ok(());
                }
                let events = crate::native::proxy()?;
                let id = self.current().id;
                std::thread::Builder::new().name("instalador-warp".into()).spawn(move||{
                    let result=setup::install().map_err(|_|"Não foi possível preparar o WARP. Confira a instalação e os termos da Cloudflare.");
                    let _=events.send_event(crate::Msg::Warp(id,result.and_then(|_|warp::start())));
                })?;
                self.connecting = true;
                return Ok(());
            }
        } else if !self
            .ctx
            .data_directory()
            .is_some_and(|dir| dir.join("warp-local-v1.ok").is_file())
            && choices(&[
                Choice::heading("VectraVPN", "Só na nova aba e nas que ela abrir"),
                Choice::new("Conectar e abrir aba", "Preparar o WARP no modo local").detail(),
                Choice::heading(
                    "O WARP pode ficar ligado ao sair",
                    "A Cloudflare recebe os destinos",
                ),
                Choice::new("Cancelar", ""),
            ])? != 2
        {
            return Ok(());
        }
        self.begin_vpn()
    }

    pub(super) fn begin_vpn(&mut self) -> crate::Result<()> {
        if self.connecting {
            return Ok(());
        }
        let events = crate::native::proxy()?;
        let id = self.current().id;
        std::thread::Builder::new()
            .name("vectra-vpn".into())
            .spawn(move || {
                let _ = events.send_event(crate::Msg::Warp(id, warp::start()));
            })?;
        self.connecting = true;
        Ok(())
    }
    pub(super) fn vpn_connected(
        &mut self,
        tab: u64,
        result: std::result::Result<(), &'static str>,
    ) -> crate::Result<()> {
        self.connecting = false;
        if !self.tabs.iter().any(|t| t.id == tab) {
            return Ok(());
        }
        if self.shell.locked() || self.current().id != tab || self.panel != crate::Panel::Page {
            self.vpn_ready = Some((tab, result));
            return Ok(());
        }
        self.finish_vpn(result)
    }
    pub(super) fn finish_vpn(
        &mut self,
        result: std::result::Result<(), &'static str>,
    ) -> crate::Result<()> {
        result?;
        warp::check()?;
        if self.current().vpn.active() {
            // Do not replay a submitted form on reconnect.
            return self.render(false, true);
        }
        #[cfg(not(feature = "dev-mcp"))]
        if !self.current().private
            && let Some(dir) = self.ctx.data_directory()
        {
            // Optional marker. A missing marker asks for consent again.
            if std::fs::create_dir_all(dir).is_ok() {
                let _ = std::fs::File::create_new(dir.join("warp-local-v1.ok"));
            }
        }
        let i = self.append_tab(true)?;
        self.tabs[i].vpn = Route::Warp;
        self.select(i)
    }
}

// The caller applies the same bounded setup timeout as the DNS bridge.
// Authenticate the connected socket, not just a previously observed listener.
pub(super) async fn connect(host: &str, port: u16) -> Result<TcpStream> {
    if !matches!(port, 80 | 443)
        || !crate::dns::valid_host(host)
        || crate::google::blocked_host(host)
    {
        return Err(ErrorKind::PermissionDenied.into());
    }
    let mut stream = TcpStream::connect((Ipv4Addr::LOCALHOST, warp::PORT)).await?;
    let client_port = stream.local_addr()?.port();
    tokio::task::spawn_blocking(move || warp::check_peer(client_port))
        .await
        .map_err(Error::other)?
        .map_err(Error::other)?;
    stream.set_nodelay(true)?;
    tunnel(&mut stream, host, port).await?;
    Ok(stream)
}

async fn tunnel<S: AsyncRead + AsyncWrite + Unpin>(s: &mut S, host: &str, port: u16) -> Result<()> {
    let n = host.len();
    if !(1..=253).contains(&n) {
        return Err(ErrorKind::InvalidInput.into());
    }
    s.write_all(&[5, 1, 0]).await?;
    let mut hello = [0; 2];
    s.read_exact(&mut hello).await?;
    if hello != [5, 0] {
        return Err(ErrorKind::PermissionDenied.into());
    }
    // SOCKS5 ATYP=domain. Only the peer resolves the destination.
    let mut buf = [0; 260];
    buf[..5].copy_from_slice(&[5, 1, 0, 3, n as u8]);
    buf[5..5 + n].copy_from_slice(host.as_bytes());
    buf[5 + n..7 + n].copy_from_slice(&port.to_be_bytes());
    s.write_all(&buf[..7 + n]).await?;
    s.read_exact(&mut buf[..4]).await?;
    if buf[..3] != [5, 0, 0] {
        return Err(ErrorKind::ConnectionRefused.into());
    }
    let bytes = match buf[3] {
        1 => 4,
        4 => 16,
        3 => usize::from(s.read_u8().await?),
        _ => 0,
    };
    if bytes == 0 {
        return Err(ErrorKind::InvalidData.into());
    }
    s.read_exact(&mut buf[..bytes + 2]).await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn warp_exit_check_requires_a_verified_local_proxy_and_explicit_selection() {
        assert_eq!(warp_action(false, 2), None);
        assert_eq!(warp_action(true, 2), Some(WarpAction::Verify));
        for local in [false, true] {
            assert_eq!(warp_action(local, 0), None);
            assert_eq!(warp_action(local, 1), None);
            assert_eq!(warp_action(local, 3), Some(WarpAction::Reconnect));
            assert_eq!(warp_action(local, 4), Some(WarpAction::Close));
        }
    }

    #[test]
    fn socks_forwards_the_name_and_consumes_only_the_reply() {
        tokio::runtime::Builder::new_current_thread()
            .build()
            .unwrap()
            .block_on(async {
                for (kind, address) in [(1, vec![0; 4]), (3, vec![1, b'x']), (4, vec![0; 16])] {
                    let (mut client, mut remote) = tokio::io::duplex(128);
                    remote.write_all(&[5, 0, 5, 0, 0, kind]).await.unwrap();
                    remote.write_all(&address).await.unwrap();
                    remote.write_all(&[0, 0, 42]).await.unwrap();
                    remote.shutdown().await.unwrap();
                    tunnel(&mut client, "example.org", 443).await.unwrap();
                    assert_eq!(client.read_u8().await.unwrap(), 42);
                    client.shutdown().await.unwrap();
                    let mut req = Vec::new();
                    remote.read_to_end(&mut req).await.unwrap();
                    assert_eq!(&req, b"\x05\x01\x00\x05\x01\x00\x03\x0bexample.org\x01\xbb");
                }
                for response in [
                    &[5, 255][..],
                    &[5, 0, 5, 5, 0, 1],
                    &[5, 0, 5, 0, 0, 3, 0],
                    &[5, 0, 5, 0, 0, 1, 0],
                ] {
                    let (mut client, mut remote) = tokio::io::duplex(128);
                    remote.write_all(response).await.unwrap();
                    remote.shutdown().await.unwrap();
                    assert!(tunnel(&mut client, "example.org", 443).await.is_err());
                }
            });
    }
}
