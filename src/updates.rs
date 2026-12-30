//! Bounded checks on normal startup or an explicit request. No timer, resident worker or updater service.
use crate::{Result, shields::https::Client};
use std::{
    fs::{self, File, OpenOptions},
    io::{Read, Write},
    os::windows::fs::OpenOptionsExt,
    path::{Path, PathBuf},
    time::Duration,
};
use windows::Win32::{
    Foundation::{APPMODEL_ERROR_NO_PACKAGE, ERROR_INSUFFICIENT_BUFFER, WIN32_ERROR},
    Security::Cryptography::*,
    Storage::Packaging::Appx::GetCurrentPackageFullName,
};

const PUBLIC: &[u8] = include_bytes!("update-key.blob");
const MAX: usize = 16 << 20;
const DAY: Duration = Duration::from_secs(86400);

fn hash(data: &[u8]) -> Result<[u8; 32]> {
    let mut digest = [0; 32];
    // SAFETY: bounded slices outlive this synchronous CNG call.
    unsafe {
        BCryptHash(BCRYPT_SHA256_ALG_HANDLE, None, data, &mut digest).ok()?;
    }
    Ok(digest)
}

fn authenticate(bytes: &[u8]) -> Result<&str> {
    let (signature, message) = bytes.split_at_checked(384).ok_or("Manifesto incompleto")?;
    let digest = hash(message)?;
    let mut key = BCRYPT_KEY_HANDLE::default();
    let padding = BCRYPT_PSS_PADDING_INFO {
        pszAlgId: BCRYPT_SHA256_ALGORITHM,
        cbSalt: 32,
    };
    // SAFETY: only the embedded public key is imported. CNG borrows the buffers
    // synchronously. Destroy the handle even when verification fails.
    unsafe {
        BCryptImportKeyPair(
            BCRYPT_RSA_ALG_HANDLE,
            None,
            BCRYPT_RSAPUBLIC_BLOB,
            &mut key,
            PUBLIC,
            0,
        )
        .ok()?;
        let status = BCryptVerifySignature(
            key,
            Some(std::ptr::from_ref(&padding).cast()),
            &digest,
            signature,
            BCRYPT_PAD_PSS,
        );
        BCryptDestroyKey(key).ok()?;
        status.ok()?;
    }
    Ok(std::str::from_utf8(message)?)
}

fn version(text: &str) -> Result<[u16; 3]> {
    let mut parts = text.split('.');
    let mut out = [0; 3];
    for part in &mut out {
        let raw = parts.next().ok_or("Versão incompleta")?;
        *part = raw.parse()?;
        if raw != part.to_string() {
            return Err("Versão inválida".into());
        }
    }
    if parts.next().is_some() {
        return Err("Versão longa".into());
    }
    Ok(out)
}

struct Release<'a> {
    number: &'a str,
    size: usize,
    digest: &'a str,
}
impl<'a> Release<'a> {
    fn parse(bytes: &'a [u8], current: &str) -> Result<Option<Self>> {
        let mut fields = authenticate(bytes)?.split('|');
        if fields.next() != Some("VectraHorizon/win-x64/v1") {
            return Err("Canal inválido".into());
        }
        let number = fields.next().ok_or("Versão ausente")?;
        let size = fields.next().ok_or("Tamanho ausente")?.parse()?;
        let digest = fields.next().ok_or("Resumo ausente")?;
        if fields.next().is_some()
            || !(1024..=MAX).contains(&size)
            || digest.len() != 64
            || !digest.bytes().all(|b| b.is_ascii_hexdigit())
        {
            return Err("Manifesto inválido".into());
        }
        Ok((version(number)? > version(current)?).then_some(Self {
            number,
            size,
            digest,
        }))
    }

    fn verify(&self, data: &[u8]) -> Result<()> {
        if data.len() != self.size {
            return Err("Tamanho incorreto".into());
        }
        let digest = hash(data)?.map(|b| format!("{b:02X}")).concat();
        if digest != self.digest {
            return Err("Instalador alterado".into());
        }
        Ok(())
    }
}

fn origin(raw: &str) -> Result<String> {
    let url = url::Url::parse(raw.trim())?;
    if url.scheme() != "https"
        || url.host_str().is_none()
        || url.port().is_some()
        || url.password().is_some()
        || !url.username().is_empty()
        || url.fragment().is_some()
        || url.query().is_some()
    {
        return Err("Canal HTTPS inválido".into());
    }
    Ok(url.as_str().trim_end_matches('/').to_owned())
}

mod install;
pub(crate) use install::Session;

const CURRENT: &str = env!("CARGO_PKG_VERSION");
const READY: &str = "ready.vhu";

#[derive(Debug)]
struct Package {
    path: PathBuf,
    number: String,
    _lock: File,
}

fn publish(path: &Path, data: &[u8]) -> Result<()> {
    let temp = path.with_extension(format!(
        "{:032x}.part",
        windows::core::GUID::new()?.to_u128()
    ));
    let mut out = OpenOptions::new()
        .create_new(true)
        .write(true)
        .share_mode(0)
        .open(&temp)?;
    let result = out.write_all(data).and_then(|()| out.sync_all());
    drop(out);
    if let Err(e) = result.and_then(|()| fs::rename(&temp, path)) {
        let _ = fs::remove_file(temp);
        return Err(e.into());
    }
    Ok(())
}

impl Release<'_> {
    fn name(&self) -> String {
        format!("VectraHorizon-{}-x64.msi", self.number)
    }

    fn open(&self, dir: &Path) -> Result<Package> {
        // Recheck the on-disk bytes and deny writes and deletion until the consumer exits.
        let path = dir.join(self.name());
        let file = OpenOptions::new().read(true).share_mode(1).open(&path)?;
        let mut data = Vec::with_capacity(self.size + 1);
        (&file).take(self.size as u64 + 1).read_to_end(&mut data)?;
        self.verify(&data)?;
        Ok(Package {
            path,
            number: self.number.to_owned(),
            _lock: file,
        })
    }
}

fn cached(dir: &Path, current: &str) -> Result<Option<Package>> {
    let path = dir.join(READY);
    if !path.try_exists()? {
        return Ok(None);
    }
    let mut bytes = Vec::new();
    File::open(path)?.take(1025).read_to_end(&mut bytes)?;
    if bytes.len() > 1024 {
        return Err("Manifesto longo demais".into());
    }
    Release::parse(&bytes, current)?
        .map(|r| r.open(dir))
        .transpose()
}

fn check(
    dir: &Path,
    channel: &str,
    current: &str,
    get: impl Fn(&str, usize) -> Result<Vec<u8>>,
) -> Result<Option<Package>> {
    let channel = origin(channel)?;
    let descriptor = get(&format!("{channel}/latest.vhu"), 1024)?;
    let Some(release) = Release::parse(&descriptor, current)? else {
        return Ok(None);
    };
    let package = match release.open(dir) {
        Ok(verified) => verified,
        Err(_) => {
            let name = release.name();
            let data = get(&format!("{channel}/{name}"), release.size)?;
            release.verify(&data)?;
            publish(&dir.join(name), &data)?;
            release.open(dir)?
        }
    };
    // Only a complete, independently validated pair can become pending.
    publish(&dir.join(READY), &descriptor)?;
    Ok(Some(package))
}

fn due(path: &Path) -> bool {
    !fs::metadata(path)
        .and_then(|m| m.modified())
        .ok()
        .and_then(|t| t.elapsed().ok())
        .is_some_and(|age| age < DAY)
}

fn enabled(base: &Path) -> Result<Option<String>> {
    let config = base.join("canal.txt");
    let raw = if config.try_exists()? {
        let mut s = String::new();
        File::open(config)?.take(2049).read_to_string(&mut s)?;
        if s.trim().is_empty() {
            return Ok(None);
        }
        if s.len() > 2048 {
            return Err("Configuração de canal longa demais".into());
        }
        s
    } else if let Some(default) = option_env!("VECTRA_UPDATE_URL") {
        default.to_string()
    } else {
        return Ok(None);
    };
    Ok(Some(origin(&raw)?))
}

fn needed(base: &Path) -> bool {
    let dir = base.join("Updates");
    (option_env!("VECTRA_UPDATE_URL").is_some() || base.join("canal.txt").is_file())
        && (dir.join(READY).is_file() || due(&dir.join("last-check")))
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Trigger {
    Startup,
    Manual,
}

#[derive(Debug)]
pub(crate) enum Outcome {
    Ready(Box<Notice>),
    Current,
    Disabled,
    Busy,
    Failed,
}

fn prepare(base: &Path, dir: &Path, trigger: Trigger, installed: bool) -> Result<Outcome> {
    let Some(channel) = enabled(base)? else {
        return Ok(Outcome::Disabled);
    };
    fs::create_dir_all(dir)?;
    let lock = OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(false)
        .open(dir.join("checking.lock"))?;
    match lock.try_lock() {
        Ok(()) => (),
        Err(fs::TryLockError::WouldBlock) => {
            return Ok(match cached(dir, CURRENT)? {
                Some(pkg) => Outcome::ready(pkg, installed),
                None => Outcome::Busy,
            });
        }
        Err(fs::TryLockError::Error(e)) => return Err(e.into()),
    }
    let package = refresh(dir, &channel, CURRENT, trigger, |address, limit| {
        Ok(Client::update(address, limit)?)
    })?;
    Ok(match package {
        Some(pkg) => Outcome::ready(pkg, installed),
        None => Outcome::Current,
    })
}

fn refresh(
    dir: &Path,
    channel: &str,
    current: &str,
    trigger: Trigger,
    get: impl Fn(&str, usize) -> Result<Vec<u8>>,
) -> Result<Option<Package>> {
    let stamp = dir.join("last-check");
    let ready = dir.join(READY);
    let pending = match cached(dir, current) {
        Ok(package) => {
            if package.is_none() && ready.try_exists()? {
                fs::remove_file(&ready)?;
            }
            if trigger == Trigger::Startup && !due(&stamp) {
                return Ok(package);
            }
            package
        }
        // Retry a broken pair immediately, even with a recent check stamp.
        Err(_) => None,
    };
    // A postponed package must neither block a newer fix nor be downgraded.
    let floor = pending.as_ref().map_or(current, |p| p.number.as_str());
    let result = match check(dir, channel, floor, get) {
        Ok(next) => next.or(pending),
        Err(_) if pending.is_some() => {
            let _ = publish(
                &dir.join("status.txt"),
                "Consulta indisponível. Mantida a atualização verificada.".as_bytes(),
            );
            return Ok(pending);
        }
        Err(e) => return Err(e),
    };
    if result.is_none() && ready.try_exists()? {
        fs::remove_file(ready)?;
    }
    publish(&stamp, b"1")?;
    let _ = fs::remove_file(dir.join("status.txt"));
    Ok(result)
}

#[derive(Debug)]
pub(crate) struct Notice {
    package: Package,
    installed: bool,
    selected: bool,
}

impl Notice {
    fn show(&self) {
        crate::native::update_notice(&self.package.number, self.installed, self.selected);
    }
    pub(crate) fn toggle(&mut self) {
        self.selected = !self.selected;
        self.show();
    }
}

impl Outcome {
    fn ready(package: Package, installed: bool) -> Self {
        Self::Ready(Box::new(Notice {
            package,
            installed,
            selected: installed,
        }))
    }
}

// Only an explicitly unpackaged process may enter the MSI update channel.
fn update_restriction(identity: WIN32_ERROR) -> Option<&'static str> {
    match identity {
        APPMODEL_ERROR_NO_PACKAGE => None,
        ERROR_INSUFFICIENT_BUFFER => Some("Atualize pela Microsoft Store."),
        _ => Some("Não foi possível identificar a instalação."),
    }
}

pub(crate) struct Tracker {
    installed: bool,
    checking: bool,
    pub(crate) notice: Option<Notice>,
}

impl Tracker {
    pub(crate) fn new(installed: bool) -> Self {
        Self {
            installed,
            checking: false,
            notice: None,
        }
    }

    pub(crate) fn start(&mut self, base: &Path, trigger: Trigger) -> Result<()> {
        if self.checking {
            return Ok(());
        }
        let mut length = 0;
        // SAFETY: size query only. The API writes the required UTF-16 count to length.
        let identity = unsafe { GetCurrentPackageFullName(&mut length, None) };
        if let Some(reason) = update_restriction(identity) {
            crate::native::update_status(reason, false);
            return Ok(());
        }
        if trigger == Trigger::Startup && !needed(base) {
            return Ok(());
        }
        let events = crate::native::proxy()?;
        let installed = self.installed;
        let base = base.to_owned();
        std::thread::Builder::new()
            .name("Atualização".into())
            .spawn(move || {
                let dir = base.join("Updates");
                let outcome = prepare(&base, &dir, trigger, installed).unwrap_or_else(|_| {
                    let _ = publish(
                        &dir.join("status.txt"),
                        "Falha na consulta ou na verificação da atualização.".as_bytes(),
                    );
                    Outcome::Failed
                });
                let _ = events.send_event(crate::Msg::UpdateChecked(outcome));
            })?;
        self.checking = true;
        crate::native::update_status("Consultando o canal…", true);
        Ok(())
    }

    pub(crate) fn complete(&mut self, outcome: Outcome) {
        self.checking = false;
        let message = match outcome {
            Outcome::Ready(mut next) => {
                // A second check must preserve the user's choice to postpone.
                if let Some(previous) = &self.notice {
                    next.selected = previous.selected;
                }
                next.show();
                self.notice = Some(*next);
                "Atualização pronta no menu …"
            }
            Outcome::Current => "Você está na versão mais recente.",
            Outcome::Disabled => "Canal de atualizações desativado.",
            Outcome::Busy => "Outra janela está verificando.",
            Outcome::Failed => "Falha ao verificar. Tente novamente.",
        };
        crate::native::update_status(message, false);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    const SIGNED: &[u8] = include_bytes!("update-test.vhu");

    #[test]
    fn pinned_release_rejects_forgery_and_rollback() {
        let expected = Release::parse(SIGNED, "1.1.3").unwrap().unwrap();
        assert_eq!(expected.number, "1.1.4");
        assert!(expected.verify(&vec![0; expected.size]).is_err());
        assert!(expected.verify(b"truncated").is_err());
        for current in ["1.1.4", "1.1.10", "2.0.0"] {
            assert!(Release::parse(SIGNED, current).unwrap().is_none());
        }
        for at in [0, 383, 384, SIGNED.len() - 1] {
            let mut changed = SIGNED.to_vec();
            changed[at] ^= 1;
            assert!(Release::parse(&changed, "1.0.0").is_err());
        }
        assert!(Release::parse(&SIGNED[..12], "1.0.0").is_err());
    }

    #[test]
    fn rejects_credentials_and_untrusted_paths() {
        for raw in [
            "file:///c:/",
            "http://example.org",
            "https://x@y.test",
            "https://t.test/?id=4",
            "https://t.test:4000/",
            "https://t.test/#x",
        ] {
            assert!(origin(raw).is_err());
        }
        for bad in ["1.2", "1.2.3.4", "1.02.3", "1.2.3/../../a"] {
            assert!(version(bad).is_err());
        }
        let result = check(
            Path::new("."),
            "https://updates.test/bin/",
            "1.1.5",
            |address, limit| {
                assert_eq!(address, "https://updates.test/bin/latest.vhu");
                assert_eq!(limit, 1024);
                Ok(SIGNED.to_vec())
            },
        );
        assert!(result.unwrap().is_none());
    }

    #[test]
    fn saved_release_survives_a_restart_without_network() -> Result<()> {
        let dir = std::env::temp_dir().join(format!(
            "vh-atualização-{}",
            windows::core::GUID::new()?.to_u128()
        ));
        fs::create_dir(&dir)?;
        // Use the distributed pair. Archived releases are not required for a clean checkout.
        let manifest = fs::read("distribuicao/latest.vhu")?;
        let current = env!("CARGO_PKG_VERSION");
        let previous = "1.8.1";
        let name = concat!("VectraHorizon-", env!("CARGO_PKG_VERSION"), "-x64.msi");
        let path = dir.join(name);
        fs::write(&path, b"interrupted")?;
        let release = check(&dir, "https://updates.test", previous, |address, limit| {
            if address.ends_with("/latest.vhu") {
                return Ok(manifest.clone());
            }
            assert_eq!(address, format!("https://updates.test/{name}"));
            let bytes = fs::read(Path::new("distribuicao").join(name))?;
            assert_eq!(limit, bytes.len());
            Ok(bytes)
        })?
        .unwrap();
        assert!(fs::write(&path, b"tamper").is_err());
        drop(release);
        assert_eq!(cached(&dir, previous)?.unwrap().number, current);
        assert_eq!(cached(&dir, "1.9.0")?.unwrap().number, current);
        let offline = refresh(
            &dir,
            "https://updates.test",
            previous,
            Trigger::Startup,
            |_, _| Err("offline".into()),
        )?;
        assert_eq!(offline.unwrap().number, current);
        assert!(!dir.join("last-check").exists());
        assert!(dir.join("status.txt").exists());
        let refreshed = refresh(
            &dir,
            "https://updates.test",
            previous,
            Trigger::Startup,
            |url, _| {
                assert!(url.ends_with("/latest.vhu"));
                Ok(manifest.clone())
            },
        )?;
        assert_eq!(refreshed.unwrap().number, current);
        assert!(!dir.join("status.txt").exists());
        let recent = refresh(
            &dir,
            "https://updates.test",
            previous,
            Trigger::Startup,
            |_, _| panic!("unexpected network"),
        )?;
        assert_eq!(recent.unwrap().number, current);
        fs::remove_file(dir.join("last-check"))?;
        assert!(cached(&dir, current)?.is_none());
        fs::write(&path, b"truncated")?;
        assert!(cached(&dir, previous).is_err());
        fs::write(dir.join("ready.vhu"), b"invalid")?;
        assert!(cached(&dir, previous).is_err());
        fs::remove_file(path)?;
        fs::remove_file(dir.join("ready.vhu"))?;
        fs::remove_dir(dir)?;
        Ok(())
    }

    #[test]
    fn manual_check_bypasses_stamp_but_verifies_signature() -> Result<()> {
        let dir = std::env::temp_dir().join(format!(
            "vh-manual-{}",
            windows::core::GUID::new()?.to_u128()
        ));
        fs::create_dir(&dir)?;
        let stamp = dir.join("last-check");
        fs::write(&stamp, b"1")?;
        let channel = "https://updates.test";
        let requests = std::cell::Cell::new(0);
        let get = |_: &str, _: usize| {
            requests.set(requests.get() + 1);
            Ok(SIGNED.to_vec())
        };
        assert!(refresh(&dir, channel, CURRENT, Trigger::Manual, get)?.is_none());
        assert_eq!(requests.get(), 1);
        assert!(
            refresh(&dir, channel, CURRENT, Trigger::Manual, |_, _| Ok(vec![
                0;
                400
            ]))
            .is_err()
        );
        assert!(!dir.join(READY).exists());
        fs::remove_file(stamp)?;
        fs::remove_dir(dir)?;
        Ok(())
    }

    #[test]
    fn manual_check_distinguishes_disabled_and_busy_channels() -> Result<()> {
        let base =
            std::env::temp_dir().join(format!("vh-busy-{}", windows::core::GUID::new()?.to_u128()));
        let dir = base.join("Updates");
        fs::create_dir_all(&dir)?;
        let config = base.join("canal.txt");
        fs::write(&config, b"")?;
        assert!(matches!(
            prepare(&base, &dir, Trigger::Manual, true)?,
            Outcome::Disabled
        ));
        fs::write(&config, b"https://updates.test")?;
        let path = dir.join("checking.lock");
        let lock = File::create(&path)?;
        lock.lock()?;
        assert!(matches!(
            prepare(&base, &dir, Trigger::Manual, true)?,
            Outcome::Busy
        ));
        drop(lock);
        fs::remove_file(path)?;
        fs::remove_file(config)?;
        fs::remove_dir(dir)?;
        fs::remove_dir(base)?;
        Ok(())
    }

    #[test]
    fn only_unpackaged_apps_use_the_msi_channel() {
        assert!(update_restriction(APPMODEL_ERROR_NO_PACKAGE).is_none());
        assert!(update_restriction(ERROR_INSUFFICIENT_BUFFER).is_some());
        assert!(update_restriction(windows::Win32::Foundation::ERROR_ACCESS_DENIED).is_some());
    }

    #[test]
    fn recent_check_suppresses_next_start() {
        let dir = std::env::temp_dir().join(format!("vh-cadence-{}", std::process::id()));
        fs::create_dir(&dir).unwrap();
        fs::create_dir(dir.join("Updates")).unwrap();
        let stamp = dir.join("Updates/last-check");
        let config = dir.join("canal.txt");
        fs::write(&config, "https://updates.test").unwrap();
        assert!(due(&stamp));
        fs::write(&stamp, b"1").unwrap();
        assert!(!needed(&dir));
        fs::write(dir.join("Updates/ready.vhu"), SIGNED).unwrap();
        assert!(needed(&dir));
        fs::remove_file(dir.join("Updates/ready.vhu")).unwrap();
        fs::remove_file(config).unwrap();
        fs::remove_file(stamp).unwrap();
        fs::remove_dir(dir.join("Updates")).unwrap();
        fs::remove_dir(dir).unwrap();
    }
}
