//! DNS choice is per running browser unless the user explicitly confirms
//! an adapter change. Neither URLs nor resolver history go to preferences.
mod bridge;
mod doh;
mod owner;
mod settings;
pub(crate) mod system;
pub(crate) use bridge::Bridge;
pub(crate) use doh::{set_destination, valid_host, verify_destination};
pub(crate) use settings::{Settings, Update};

use std::net::Ipv4Addr;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Provider {
    Google,
    Cloudflare,
    Security,
}

impl Provider {
    pub(crate) fn destinations(self, host: &str) -> Result<Vec<std::net::IpAddr>, &'static str> {
        doh::resolve(self, host).map(|answer| answer.addresses)
    }
    pub(crate) fn ipv4(self) -> [Ipv4Addr; 2] {
        match self {
            Self::Google => [[8, 8, 8, 8], [8, 8, 4, 4]],
            Self::Cloudflare => [[1, 1, 1, 1], [1, 0, 0, 1]],
            Self::Security => [[1, 1, 1, 2], [1, 0, 0, 2]],
        }
        .map(Ipv4Addr::from)
    }

    pub(crate) fn label(self) -> &'static str {
        match self {
            Self::Google => "Google",
            Self::Cloudflare => "Cloudflare",
            Self::Security => "Cloudflare Security",
        }
    }
}

#[cfg(feature = "dev-mcp")]
pub(crate) fn probe() -> crate::Result<()> {
    let (manual, count) = system::current()?.diagnostics();
    println!("IPv4 lido sem elevação. DNS manual = {manual}, servidores efetivos = {count}");
    let mut failures = 0;
    for p in [Provider::Google, Provider::Cloudflare, Provider::Security] {
        for (index, ip) in p.ipv4().into_iter().enumerate() {
            let start = std::time::Instant::now();
            let result = doh::probe(p, index == 1);
            if result.is_err() {
                failures += 1;
            }
            println!(
                "{} {ip} {:?} {} ms",
                p.label(),
                result.map(|a| (a.addresses.len(), a.ttl)),
                start.elapsed().as_millis()
            );
        }
    }
    doh::probe_security()?;
    println!("Domínio de teste da Cloudflare resolvido no modo comum e bloqueado no Security.");
    if failures != 0 {
        return Err(format!("{failures} consulta(s) de DNS falharam.").into());
    }
    Ok(())
}
