//! A first-use installer, never run at startup. Only the exact vendor package
//! reviewed for this build is allowed, even if the server changes its contents.
use crate::{Browser, Result, shields::https::Client};
use std::{
    fs::{self, File, OpenOptions},
    io::{Read, Seek},
    os::windows::{ffi::OsStringExt, fs::OpenOptionsExt},
    path::PathBuf,
};
use tao::platform::windows::WindowExtWindows;
use windows::{
    Win32::{
        Foundation::HWND, Security::Cryptography::*,
        System::SystemInformation::GetSystemDirectoryW, UI::WindowsAndMessaging::*,
    },
    core::{GUID, w},
};

const PIN: &str = "886A97433AFFFE0233EA61CFF18D6893EBE1586DF5A67DB5D8075385DB1E2C5E";
pub(super) fn consent(b: &Browser) -> bool {
    // SAFETY: the dialog borrows the current owner only for this call.
    unsafe {
        MessageBoxW(
            Some(HWND(b.window.hwnd() as _)),
            w!(
                "Baixar e abrir o instalador oficial do Cloudflare WARP (69 MB)?\n\nO WARP instala um serviço no Windows. Conclua as etapas da Cloudflare e deixe a chave desligada. O Vectra vai conectar as abas VPN. A Cloudflare recebe os destinos. O WARP pode continuar conectado no modo local depois de fechar as abas.\n\nVocê pode continuar navegando durante o download."
            ),
            w!("Preparar VectraVPN"),
            MB_YESNO | MB_DEFBUTTON2 | MB_ICONINFORMATION,
        ) == IDYES
    }
}
fn verify(file: &mut File) -> Result<()> {
    let mut h = BCRYPT_HASH_HANDLE::default();
    let mut digest = [0; 32];
    let mut buf = [0u8; 32768];
    file.rewind()?;
    // SAFETY: CNG owns its internal buffer. All byte slices are borrowed
    // synchronously, and the handle is released even on I/O failure.
    unsafe {
        BCryptCreateHash(BCRYPT_SHA256_ALG_HANDLE, &mut h, None, None, 0).ok()?;
        let result = (|| -> Result<()> {
            loop {
                let n = file.read(&mut buf)?;
                if n == 0 {
                    break;
                }
                BCryptHashData(h, &buf[..n], 0).ok()?;
            }
            BCryptFinishHash(h, &mut digest, 0).ok()?;
            Ok(())
        })();
        BCryptDestroyHash(h).ok()?;
        result?;
    }
    if digest.map(|b| format!("{b:02X}")).concat() != PIN {
        return Err("O instalador mudou.".into());
    }
    Ok(())
}

pub(super) fn install() -> Result<()> {
    let mut buf = [0u16; 512];
    // SAFETY: GetSystemDirectoryW receives the entire writable buffer.
    let n = unsafe { GetSystemDirectoryW(Some(&mut buf)) } as usize;
    if n == 0 || n >= buf.len() {
        return Err("Windows indisponível.".into());
    }
    let system = PathBuf::from(std::ffi::OsString::from_wide(&buf[..n]));
    let base = crate::storage()?;
    fs::create_dir_all(&base)?;
    let dir = base.join(format!("WARP-{:032x}", GUID::new()?.to_u128()));
    fs::create_dir(&dir)?;
    let path = dir.join("Cloudflare_WARP.msi");
    let result = (|| -> Result<()> {
        let mut download = OpenOptions::new()
            .write(true)
            .create_new(true)
            .share_mode(0)
            .open(&path)?;
        Client::warp(&mut download)?;
        download.sync_all()?;
        drop(download);
        fs::write(
            dir.join("Cloudflare_WARP.msi:Zone.Identifier"),
            b"[ZoneTransfer]\r\nZoneId=3\r\n",
        )?;
        let mut locked = OpenOptions::new().read(true).share_mode(1).open(&path)?;
        verify(&mut locked)?;
        let status = std::process::Command::new(system.join("msiexec.exe"))
            .current_dir(system)
            .arg("/i")
            .arg(&path)
            .status()?;
        if !status.success() {
            return Err("Instalação interrompida.".into());
        }
        Ok(())
    })();
    let _ = fs::remove_file(&path);
    let _ = fs::remove_dir(dir);
    result
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn unrelated_package_is_never_allowed() -> Result<()> {
        let mut file = File::open("Cargo.toml")?;
        assert!(verify(&mut file).is_err());
        Ok(())
    }
}
