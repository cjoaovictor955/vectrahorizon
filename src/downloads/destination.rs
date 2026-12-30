//! Keep WebView2's own file, including any Zone.Identifier stream. Only
//! publish it via a same-volume rename that fails if the name was taken.
use crate::{Result, native::wide};
use std::{
    fs::{self, File},
    os::windows::fs::{MetadataExt, OpenOptionsExt},
    path::{Path, PathBuf},
};
use windows::{
    Win32::{
        Storage::FileSystem::{
            FILE_ATTRIBUTE_REPARSE_POINT, FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT,
            FILE_LIST_DIRECTORY, FILE_SHARE_READ, FILE_SHARE_WRITE, GetDriveTypeW,
            GetVolumeInformationW, MOVE_FILE_FLAGS, MoveFileExW,
        },
        System::Com::CoCreateGuid,
    },
    core::PCWSTR,
};

const INVALID: &str = "Escolha um nome válido em uma pasta local, sem links.";
const TAKEN: &str = "Esse nome já existe. Escolha outro para preservar o arquivo.";

fn safe_component(name: &str) -> bool {
    if name.is_empty()
        || name.trim() != name
        || name.ends_with('.')
        || name.chars().any(|c| {
            c.is_control()
                || matches!(c,
            '\\' | '/' | ':' | '<' | '>' | '"' | '*' | '?' | '|' | '\u{00ad}' |
            '\u{061c}' | '\u{200b}'..='\u{200f}' | '\u{2028}'..='\u{202e}' |
            '\u{2060}'..='\u{206f}' | '\u{feff}' | '\u{fffd}')
        })
    {
        return false;
    }
    let stem = name.split('.').next().unwrap_or_default().trim_end();
    if ["CON", "PRN", "AUX", "NUL", "CONIN$", "CONOUT$", "CLOCK$"]
        .iter()
        .any(|device| stem.eq_ignore_ascii_case(device))
    {
        return false;
    }
    !stem.split_at_checked(3).is_some_and(|(prefix, suffix)| {
        (prefix.eq_ignore_ascii_case("COM") || prefix.eq_ignore_ascii_case("LPT"))
            && matches!(
                suffix,
                "0" | "1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9" | "¹" | "²" | "³"
            )
    })
}

fn safe_file(name: &str) -> bool {
    !name.eq_ignore_ascii_case("desktop.ini")
        && !name.eq_ignore_ascii_case("autorun.inf")
        && !name.rsplit_once('.').is_some_and(|(_, ext)| {
            ["lnk", "url", "scf", "library-ms", "search-ms", "website"]
                .iter()
                .any(|blocked| ext.eq_ignore_ascii_case(blocked))
        })
}

pub(super) fn suggestion(path: &str) -> String {
    // Never pass Shell expansions, path components, or a truncated extension to IFileDialog.
    let name = path.rsplit(['\\', '/']).next().unwrap_or_default();
    if name.encode_utf16().nth(120).is_none()
        && !name.contains('%')
        && safe_component(name)
        && safe_file(name)
    {
        name.to_owned()
    } else {
        "download.bin".into()
    }
}

fn validate_path(path: &Path) -> Result<()> {
    let raw = path.to_str().ok_or(INVALID)?;
    if !raw.as_bytes().first().is_some_and(u8::is_ascii_alphabetic)
        || raw.get(1..3) != Some(":\\")
        || raw.encode_utf16().nth(259).is_some()
        || !raw[3..].split('\\').all(safe_component)
        || !safe_file(raw.rsplit('\\').next().ok_or(INVALID)?)
    {
        return Err(INVALID.into());
    }

    // Values from GetDriveTypeW and GetVolumeInformationW in the Windows SDK.
    const DRIVE_REMOVABLE: u32 = 2;
    const DRIVE_FIXED: u32 = 3;
    const FILE_NAMED_STREAMS: u32 = 0x40000;
    let root = wide(&raw[..3]);
    let mut flags = 0;
    // SAFETY: an absolute NUL-terminated drive root, live output for this call.
    unsafe {
        let drive = PCWSTR(root.as_ptr());
        if !matches!(GetDriveTypeW(drive), DRIVE_FIXED | DRIVE_REMOVABLE) {
            return Err(INVALID.into());
        }
        GetVolumeInformationW(drive, None, None, None, Some(&mut flags), None)?;
    }
    if flags & FILE_NAMED_STREAMS == 0 {
        return Err("Escolha um disco local que preserve a marca de origem, como NTFS.".into());
    }
    let mut dir = PathBuf::from(&raw[..3]);
    let mut components = raw[3..].split('\\');
    components.next_back();
    for component in components {
        dir.push(component);
        let meta = fs::symlink_metadata(&dir)?;
        if !meta.is_dir() || meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT.0 != 0 {
            return Err(INVALID.into());
        }
    }
    Ok(())
}

fn regular(path: &Path) -> Result<()> {
    let meta = fs::symlink_metadata(path)?;
    if !meta.is_file() || meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT.0 != 0 {
        return Err(INVALID.into());
    }
    Ok(())
}

fn unique() -> windows::core::Result<String> {
    // SAFETY: COM supplies the GUID by value, with no borrowed storage.
    Ok(format!("{:032x}", unsafe { CoCreateGuid()? }.to_u128()))
}

fn lock_dir(dir: &Path) -> Result<File> {
    // Access to metadata alone would not engage Windows sharing checks.
    // Request directory read access without sharing delete/rename.
    let lock = File::options()
        .access_mode(FILE_LIST_DIRECTORY.0)
        .share_mode((FILE_SHARE_READ | FILE_SHARE_WRITE).0)
        .custom_flags((FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT).0)
        .open(dir)?;
    let meta = lock.metadata()?;
    if !meta.is_dir() || meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT.0 != 0 {
        return Err(INVALID.into());
    }
    Ok(lock)
}

pub(crate) struct Stage {
    pub file: PathBuf,
    destination: PathBuf,
    _parent: File,
    lock: Option<File>,
}

impl Stage {
    pub fn new(path: &Path) -> Result<Self> {
        validate_path(path)?;
        let parent = path.parent().ok_or(INVALID)?;
        let parent_lock = lock_dir(parent)?;
        match fs::symlink_metadata(path) {
            Ok(_) => return Err(TAKEN.into()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => (),
            Err(e) => return Err(e.into()),
        }
        let dir = parent.join(format!(".vh-{}", unique()?));
        let file = dir.join(path.file_name().ok_or(INVALID)?);
        // Leave room below MAX_PATH for the browser's partial-file extension.
        if file.to_str().ok_or(INVALID)?.encode_utf16().count() + ".crdownload".len() >= 260 {
            return Err("Escolha uma pasta ou nome mais curto.".into());
        }
        fs::create_dir(&dir)?;
        let lock = lock_dir(&dir).inspect_err(|_| {
            let _ = fs::remove_dir(&dir);
        })?;
        Ok(Self {
            file,
            destination: path.to_owned(),
            _parent: parent_lock,
            lock: Some(lock),
        })
    }

    pub fn publish(self) -> Result<PathBuf> {
        validate_path(&self.file)?;
        regular(&self.file)?;
        let source = wide(self.file.to_str().ok_or(INVALID)?);
        let target = wide(self.destination.to_str().ok_or(INVALID)?);
        // SAFETY: neither path contains interior NUL, both remain alive.
        // No MOVEFILE_REPLACE_EXISTING or MOVEFILE_COPY_ALLOWED.
        unsafe {
            MoveFileExW(
                PCWSTR(source.as_ptr()),
                PCWSTR(target.as_ptr()),
                MOVE_FILE_FLAGS(0),
            )?;
        }
        Ok(self.destination.clone())
    }
}

impl Drop for Stage {
    fn drop(&mut self) {
        // Never recursively delete, even if an unrelated file appeared here.
        // Files may already be gone after WebView2 cancellation or a successful rename.
        let _ = fs::remove_file(self.file.with_added_extension("crdownload"));
        let _ = fs::remove_file(&self.file);
        self.lock.take();
        if let Some(dir) = self.file.parent() {
            let _ = fs::remove_dir(dir);
        }
    }
}

// In private mode we do not open a Shell file dialog. The editable path
// stays in a dedicated child control and never enters the address resolver.
pub(super) fn local_choice(name: &str, location: usize) -> Result<PathBuf> {
    use windows::Win32::UI::Shell::{
        FOLDERID_Desktop, FOLDERID_Documents, FOLDERID_Downloads, KF_FLAG_DONT_VERIFY,
        SHGetKnownFolderPath,
    };
    let ids = [FOLDERID_Downloads, FOLDERID_Documents, FOLDERID_Desktop];
    // SAFETY: borrowed known folder ID and owned CoTaskMem result. No folder
    // or test file is created and no download is authorized by this lookup.
    let raw = unsafe {
        SHGetKnownFolderPath(ids.get(location).ok_or(INVALID)?, KF_FLAG_DONT_VERIFY, None)?
    };
    let dir = PathBuf::from(webview2_com::take_pwstr(raw));
    Ok(dir.join(suggestion(name)))
}

fn configured_dialog(name: &str) -> Result<windows::Win32::UI::Shell::IFileSaveDialog> {
    use windows::{
        Win32::{
            System::Com::{CLSCTX_INPROC_SERVER, CoCreateInstance},
            UI::Shell::{
                FOS_DONTADDTORECENT, FOS_FORCEFILESYSTEM, FOS_NOCHANGEDIR, FOS_NODEREFERENCELINKS,
                FOS_NOTESTFILECREATE, FOS_PATHMUSTEXIST, FileSaveDialog, IFileSaveDialog,
            },
        },
        core::w,
    };
    let name = wide(name);
    // SAFETY: the dialog copies the name synchronously on the caller's STA.
    unsafe {
        let dialog: IFileSaveDialog =
            CoCreateInstance(&FileSaveDialog, None, CLSCTX_INPROC_SERVER)?;
        dialog.SetOptions(
            FOS_NOCHANGEDIR
                | FOS_DONTADDTORECENT
                | FOS_FORCEFILESYSTEM
                | FOS_NODEREFERENCELINKS
                | FOS_NOTESTFILECREATE
                | FOS_PATHMUSTEXIST,
        )?;
        dialog.SetTitle(w!("Salvar como • Escolha um nome novo"))?;
        dialog.SetFileName(PCWSTR(name.as_ptr()))?;
        Ok(dialog)
    }
}

pub(crate) fn choose(window: &tao::window::Window, name: &str) -> Result<Option<PathBuf>> {
    use tao::platform::windows::WindowExtWindows;
    use windows::{
        Win32::{
            Foundation::{ERROR_CANCELLED, HWND},
            UI::Shell::SIGDN_FILESYSPATH,
        },
        core::HRESULT,
    };
    let dialog = configured_dialog(name)?;
    // SAFETY: Tao window and dialog share the initialized UI STA. No state
    // borrow is held across Show, which can pump a nested Windows message loop.
    unsafe {
        let shown = dialog.Show(Some(HWND(window.hwnd() as _)));
        if let Err(err) = shown {
            if err.code() == HRESULT::from_win32(ERROR_CANCELLED.0) {
                return Ok(None);
            }
            return Err(err.into());
        }
        let path = dialog.GetResult()?.GetDisplayName(SIGDN_FILESYSPATH)?;
        Ok(Some(webview2_com::take_pwstr(path).into()))
    }
}

#[cfg(not(feature = "dev-mcp"))]
pub(super) fn reveal(path: &Path) -> Result<()> {
    use windows::Win32::{
        System::Com::CoTaskMemFree,
        UI::Shell::{SHOpenFolderAndSelectItems, SHParseDisplayName},
    };
    validate_path(path)?;
    regular(path)?;
    let path = wide(path.to_str().ok_or(INVALID)?);
    let mut pidl = std::ptr::null_mut();
    // SAFETY: the absolute PIDL from the Shell stays live until the selection
    // call returns. A zero item count selects this file in its parent folder.
    unsafe {
        SHParseDisplayName(PCWSTR(path.as_ptr()), None, &mut pidl, 0, None)?;
        let result = SHOpenFolderAndSelectItems(pidl, None, 0);
        CoTaskMemFree(Some(pidl.cast()));
        result?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[cfg(not(feature = "dev-mcp"))]
    fn standard_dialog_options_are_enforced_without_showing_a_window() {
        use windows::Win32::{
            System::Com::{COINIT_APARTMENTTHREADED, CoInitializeEx, CoUninitialize},
            UI::Shell::{FOS_DONTADDTORECENT, FOS_FORCEFILESYSTEM, FOS_NOTESTFILECREATE},
        };
        // SAFETY: initialize and release this test thread's apartment, and
        // release the dialog before CoUninitialize. No Show call or chosen path.
        unsafe {
            CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok().unwrap();
            let dialog = configured_dialog("arquivo.txt").unwrap();
            let options = dialog.GetOptions().unwrap();
            for flag in [
                FOS_DONTADDTORECENT,
                FOS_FORCEFILESYSTEM,
                FOS_NOTESTFILECREATE,
            ] {
                assert!(options.contains(flag))
            }
            let name = webview2_com::take_pwstr(dialog.GetFileName().unwrap());
            assert_eq!(name, "arquivo.txt");
            drop(dialog);
            CoUninitialize();
        }
    }
    #[test]
    fn private_choice_keeps_only_the_safe_name_and_never_accepts_an_arbitrary_location_id() {
        let path = local_choice(r"C:\example\a.txt", 0).unwrap();
        assert!(path.is_absolute());
        assert_eq!(path.file_name().unwrap(), "a.txt");
        assert!(local_choice("a.txt", 3).is_err());
    }
    #[test]
    fn validates_windows_components_and_denies_misleading_names() {
        for name in [
            "",
            ".",
            "..",
            " abc",
            "a.",
            "abc ",
            "...\t",
            "nom\0e",
            "x:a",
            "a*b",
            "a?b",
            "a/b",
            r"a\b",
            "con.Txt",
            "nul",
            "conout$.dat",
            "PRN .bin",
            "Com¹.exe",
            "lpt2",
            "LPT³.txt.pdf",
            "x\u{202e}fdp.exe",
            "x\u{2066}txt",
            "a\u{200b}b",
            "a\u{fffd}",
        ] {
            assert!(!safe_component(name), "{name:?}");
        }
        for name in ["ação 1.txt", "COM10", "dados.tar.gz", "🚀.png", "100%.csv"] {
            assert!(safe_component(name), "{name:?}");
        }
    }

    #[test]
    fn shell_names_and_device_prefixes_are_case_insensitive_and_exact() {
        for name in ["lPt².dat", "cOm0", "conIN$.txt", "pRn .txt", "Com9.bin"] {
            assert!(!safe_component(name), "{name}");
        }
        for name in [
            "DeSkToP.InI",
            "AutoRUN.Inf",
            "🚀.LnK",
            ".URL",
            "a.Library-MS",
        ] {
            assert_eq!(suggestion(name), "download.bin", "{name}");
        }
        for name in [
            "COM11",
            "ab🚀.csv",
            "nação.txt",
            "a.url.txt",
            "myDesktop.ini",
        ] {
            assert_eq!(suggestion(name), name);
        }
    }

    #[test]
    fn suggestion_counts_utf16_units_without_cutting_the_extension() {
        let name = format!("{}.txt", "🚀".repeat(58));
        assert_eq!(suggestion(&name), name);
        assert_eq!(suggestion(&format!("a{name}")), "download.bin");
    }

    #[test]
    fn suggestion_limits_length_and_never_inserts_a_path_into_the_dialog() {
        assert_eq!(
            suggestion(r"C:\Downloads\Guia de ação.pdf"),
            "Guia de ação.pdf"
        );
        for hostile in [
            r"C:\Downloads\CON.txt",
            r"C:\Downloads\%USERPROFILE%.txt",
            "x\ny",
            "a.url",
            "foto.jpg.lnk",
            "desktop.ini",
            "x\u{202e}gpj.exe",
            "x:secret",
            &"a".repeat(256),
        ] {
            assert_eq!(suggestion(hostile), "download.bin");
        }
    }

    #[test]
    fn destination_requires_a_regular_local_absolute_path() {
        for path in [
            r"C:foo",
            r"\foo",
            r"\\?\C:\file",
            r"\\server\share\file",
            r"\\.\device",
            r"C:\..\file",
            r"C:\x\.\file",
            r"C:\x\\file",
            r"C:\x\file:",
            r"C:\x\CON.txt",
            r"C:\",
            r"C:\x\a.lnk",
            r"C:\x\Autorun.inf",
        ] {
            assert!(validate_path(Path::new(path)).is_err(), "{path:?}");
        }
    }

    #[test]
    fn publish_preserves_contents_and_security_stream() -> crate::Result<()> {
        let path = std::env::temp_dir().join(format!("vh-dl-ação-{}.txt", unique()?));
        let stage = Stage::new(&path)?;
        let directory = stage.file.parent().unwrap().to_owned();
        fs::write(&stage.file, b"download")?;
        let zone = "[ZoneTransfer]\r\nZoneId=3\r\n";
        fs::write(format!("{}:Zone.Identifier", stage.file.display()), zone)?;
        assert_eq!(stage.publish()?, path);
        assert_eq!(fs::read(&path)?, b"download");
        assert_eq!(
            fs::read_to_string(format!("{}:Zone.Identifier", path.display()))?,
            zone
        );
        fs::remove_file(&path)?;
        assert!(!directory.try_exists()?);
        Ok(())
    }

    #[test]
    fn publish_never_replaces_a_concurrently_created_file() -> crate::Result<()> {
        let path = std::env::temp_dir().join(format!("vh-dl-{}.txt", unique()?));
        let stage = Stage::new(&path)?;
        let directory = stage.file.parent().unwrap().to_owned();
        fs::write(&stage.file, b"new")?;
        fs::write(&path, b"existing")?;
        assert!(Stage::new(&path).is_err());
        assert!(stage.publish().is_err());
        assert_eq!(fs::read(&path)?, b"existing");
        fs::remove_file(&path)?;
        assert!(!directory.try_exists()?);
        Ok(())
    }

    #[test]
    fn keeps_staging_directory_in_place_until_cancelled() -> crate::Result<()> {
        let path = std::env::temp_dir().join(format!("vh-dl-{}.txt", unique()?));
        let stage = Stage::new(&path)?;
        let directory = stage.file.parent().unwrap().to_owned();
        let moved = directory.with_added_extension("moved");
        let result = fs::rename(&directory, &moved);
        if result.is_ok() {
            fs::rename(&moved, &directory)?;
        }
        assert!(result.is_err(), "staging directory was movable");
        drop(stage);
        assert!(!directory.try_exists()?);
        Ok(())
    }

    #[test]
    fn dropping_stage_removes_its_partial_file() -> crate::Result<()> {
        let path = std::env::temp_dir().join(format!("vh-dl-{}.txt", unique()?));
        let stage = Stage::new(&path)?;
        let directory = stage.file.parent().unwrap().to_owned();
        fs::write(stage.file.with_added_extension("crdownload"), b"partial")?;
        drop(stage);
        assert!(!directory.try_exists()?);
        assert!(!path.try_exists()?);
        Ok(())
    }
}
