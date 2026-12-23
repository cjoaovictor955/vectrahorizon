//! A copy of this executable can wait for the installed image to be released.
//! It accepts no executable, MSI path, URL or installer switches from callers.
use super::{CURRENT, Notice, Package, cached, enabled, publish};
use crate::{Result, apps::Site};
use std::{
    env,
    ffi::OsString,
    fs::{self, File, OpenOptions, TryLockError},
    io::Read,
    os::windows::{ffi::OsStringExt, fs::OpenOptionsExt},
    path::{Path, PathBuf},
    process::Command,
    thread,
    time::{Duration, Instant},
};
use windows::{
    Win32::System::{Registry::*, SystemInformation::GetSystemDirectoryW},
    core::w,
};

const RUNNER: &str = "VectraUpdate.exe";
const WAITER: &str = "VectraWait.exe";
const APPLY: &str = "--apply-update";
const WAIT: &str = "--wait-update";

fn installed_version() -> Result<String> {
    let mut value = [0u16; 32];
    let mut bytes = size_of_val(&value) as u32;
    // SAFETY: RegGetValueW copies a terminated REG_SZ into the supplied byte capacity.
    unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            w!("Software\\VectraHorizon\\Setup"),
            w!("Version"),
            RRF_RT_REG_SZ,
            None,
            Some(value.as_mut_ptr().cast()),
            Some(&mut bytes),
        )
        .ok()?;
    }
    let len = value
        .iter()
        .position(|&c| c == 0)
        .ok_or("Versão instalada inválida")?;
    Ok(String::from_utf16(&value[..len])?)
}

fn installer(package: &Package, automatic: bool) -> Result<Command> {
    let mut buf = [0u16; 512];
    // SAFETY: Windows receives the entire writable buffer, measured in UTF-16 units.
    let n = unsafe { GetSystemDirectoryW(Some(&mut buf)) } as usize;
    if n == 0 || n >= buf.len() {
        return Err("Pasta do Windows indisponível".into());
    }
    let system = PathBuf::from(OsString::from_wide(&buf[..n]));
    let mut command = Command::new(system.join("msiexec.exe"));
    command
        .current_dir(system)
        .arg("/i")
        .arg(&package.path)
        .args(["/norestart", "MSIRESTARTMANAGERCONTROL=DisableShutdown"]);
    if automatic {
        command.arg("/qn");
    }
    Ok(command)
}

fn gate(dir: &Path) -> std::io::Result<File> {
    OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(dir.join("browser.lock"))
}

fn wait_for(lock: &File, exclusive: bool) -> Result<()> {
    let start = Instant::now();
    let limit = Duration::from_secs(if exclusive { 5 } else { 120 });
    loop {
        match if exclusive {
            lock.try_lock()
        } else {
            lock.try_lock_shared()
        } {
            Ok(()) => return Ok(()),
            Err(TryLockError::WouldBlock) if start.elapsed() < limit => {
                thread::sleep(Duration::from_millis(50))
            }
            Err(e) => return Err(e.into()),
        }
    }
}

fn apply(base: &Path, dir: &Path, exe: &Path, expected: &str) -> Result<()> {
    let lock = gate(dir)?;
    wait_for(&lock, true)?;
    if installed_version()? != CURRENT || enabled(base)?.is_none() {
        return Err("Instalação ou canal mudou antes da atualização.".into());
    }
    let package = cached(dir, CURRENT)?
        .filter(|p| p.number == expected)
        .ok_or("Não foi possível confirmar a atualização pendente.")?;
    // The last window released the gate during shutdown. Wait for Windows to
    // unmap its image too. Do not modify the file or force a process to exit.
    let start = Instant::now();
    while let Err(e) = OpenOptions::new().write(true).open(exe) {
        if start.elapsed() >= Duration::from_secs(5) {
            return Err(e.into());
        }
        thread::sleep(Duration::from_millis(50));
    }
    let status = installer(&package, true)?.status()?;
    if status.code() == Some(3010) {
        return publish(
            &dir.join("status.txt"),
            "Atualização instalada. Reinicie o Windows para concluir.".as_bytes(),
        );
    }
    if !status.success() || installed_version()? != package.number {
        return Err(format!("O Windows Installer não confirmou a atualização ({status}).").into());
    }
    let _ = fs::remove_file(dir.join("status.txt"));
    Ok(())
}

fn launch_runner(dir: &Path, exe: &Path, mode: &str, arg: Option<&str>) -> Result<()> {
    // A reopen can race publication of RUNNER or arrive while the new version
    // is already on disk. Its own image must be independent of the old one.
    let path = dir.join(if mode == APPLY { RUNNER } else { WAITER });
    let image = fs::read(exe)?;
    let published = publish(&path, &image);
    // A second reopen can find WAITER already in use. Reuse it only if its
    // bytes match exactly. Keep the image pinned through CreateProcess.
    let file = OpenOptions::new().read(true).share_mode(1).open(&path)?;
    let mut bytes = Vec::new();
    (&file)
        .take(image.len() as u64 + 1)
        .read_to_end(&mut bytes)?;
    if bytes != image {
        published?;
        return Err("O auxiliar de atualização mudou.".into());
    }
    Command::new(path)
        .current_dir(dir)
        .arg(mode)
        .args(arg)
        .spawn()?;
    Ok(())
}

#[derive(Default)]
pub(crate) struct Session {
    shared: Option<File>,
}

impl Session {
    pub(crate) fn enter(base: &Path, site: Option<&Site>) -> Result<Option<Self>> {
        let dir = base.join("Updates");
        let exe = base
            .parent()
            .ok_or("Pasta do perfil ausente")?
            .join("Programs/VectraHorizon/VectraHorizon.exe");
        let current = env::current_exe()?;
        if current == dir.join(RUNNER) || current == dir.join(WAITER) {
            let mut args = env::args_os().skip(1);
            let mode = args.next();
            let arg = args
                .next()
                .map(|s| s.into_string().map_err(|_| "Argumento inválido"))
                .transpose()?;
            match (mode.as_ref().and_then(|s| s.to_str()), arg, args.next()) {
                (Some(APPLY), Some(number), None) if current == dir.join(RUNNER) => {
                    if let Err(e) = apply(base, &dir, &exe, &number) {
                        publish(
                            &dir.join("status.txt"),
                            format!("Falha ao atualizar. {e}").as_bytes(),
                        )?;
                    }
                }
                (Some(WAIT), origin, None) if current == dir.join(WAITER) => {
                    let lock = gate(&dir)?;
                    wait_for(&lock, false)?;
                    let mut command = Command::new(exe);
                    if let Some(raw) = origin {
                        command.arg("--app").arg(Site::from_argument(&raw)?.origin);
                    }
                    command.spawn()?;
                }
                _ => return Err("Argumentos de atualização inválidos.".into()),
            }
            return Ok(None);
        }
        if current != exe {
            return Ok(Some(Self::default()));
        }
        // A read-only cache must not prevent a normal browser launch.
        let Ok(lock) = fs::create_dir_all(&dir).and_then(|()| gate(&dir)) else {
            return Ok(Some(Self::default()));
        };
        match lock.try_lock_shared() {
            Ok(()) => {
                let _ = fs::remove_file(dir.join(RUNNER));
                let _ = fs::remove_file(dir.join(WAITER));
                let shared = installed_version()
                    .is_ok_and(|v| v == CURRENT)
                    .then_some(lock);
                Ok(Some(Self { shared }))
            }
            Err(TryLockError::WouldBlock) => {
                // An old image waiting in-process would itself block the upgrade.
                launch_runner(&dir, &exe, WAIT, site.map(|s| s.origin.as_str()))?;
                Ok(None)
            }
            Err(TryLockError::Error(e)) => Err(e.into()),
        }
    }

    pub(crate) fn installed(&self) -> bool {
        self.shared.is_some()
    }

    pub(crate) fn finish(&mut self, notice: Notice) -> Result<()> {
        if !notice.selected {
            return Ok(());
        }
        let Some(lock) = &self.shared else {
            // A portable copy never silently installs or replaces itself.
            installer(&notice.package, false)?.spawn()?;
            return Ok(());
        };
        lock.unlock()?;
        match lock.try_lock() {
            Ok(()) => (),
            // Another browser or site window is still running. Keep the signed pair.
            Err(TryLockError::WouldBlock) => return Ok(()),
            Err(TryLockError::Error(e)) => return Err(e.into()),
        }
        let dir = notice
            .package
            .path
            .parent()
            .ok_or("Pasta da atualização ausente")?;
        launch_runner(
            dir,
            &env::current_exe()?,
            APPLY,
            Some(&notice.package.number),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn installer_only_runs_quietly_for_an_installed_copy() -> Result<()> {
        let package = Package {
            path: PathBuf::from(r"C:\Teste Ação\VectraHorizon-1.6.1-x64.msi"),
            number: "1.6.1".into(),
            _lock: File::open("Cargo.toml")?,
        };
        for automatic in [false, true] {
            let command = installer(&package, automatic)?;
            assert!(
                command.get_program().eq(command
                    .get_current_dir()
                    .unwrap()
                    .join("msiexec.exe")
                    .as_os_str())
            );
            let mut args = command.get_args();
            assert_eq!(args.next().unwrap(), "/i");
            assert_eq!(args.next().unwrap(), package.path.as_os_str());
            assert_eq!(args.next().unwrap(), "/norestart");
            assert_eq!(
                args.next().unwrap(),
                "MSIRESTARTMANAGERCONTROL=DisableShutdown"
            );
            assert_eq!(
                args.next(),
                automatic.then_some(std::ffi::OsStr::new("/qn"))
            );
            assert_eq!(args.next(), None);
        }
        Ok(())
    }

    #[test]
    fn only_the_last_window_can_upgrade_and_reopen_waits() -> Result<()> {
        let dir =
            env::temp_dir().join(format!("vh-gate-{}", windows::core::GUID::new()?.to_u128()));
        fs::create_dir(&dir)?;
        let a = gate(&dir)?;
        let b = gate(&dir)?;
        a.try_lock_shared()?;
        b.try_lock_shared()?;
        a.unlock()?;
        assert!(matches!(a.try_lock(), Err(TryLockError::WouldBlock)));
        b.unlock()?;
        a.try_lock()?;
        assert!(matches!(b.try_lock_shared(), Err(TryLockError::WouldBlock)));
        a.unlock()?;
        wait_for(&b, false)?;
        drop((a, b));
        fs::remove_file(dir.join("browser.lock"))?;
        fs::remove_dir(dir)?;
        Ok(())
    }
}
