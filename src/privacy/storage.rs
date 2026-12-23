use std::{
    fs::{self, File, OpenOptions},
    io::{self, ErrorKind, Read, Write},
    os::windows::{
        fs::{MetadataExt, OpenOptionsExt},
        io::{AsRawHandle, FromRawHandle, OwnedHandle},
    },
    path::{Component, Path, PathBuf, Prefix},
    sync::mpsc::{Receiver, RecvTimeoutError},
    time::{Duration, Instant},
};
use windows::Win32::{
    Foundation::{
        ERROR_INVALID_PARAMETER, ERROR_SHARING_VIOLATION, GENERIC_READ, GENERIC_WRITE, HANDLE,
        WAIT_OBJECT_0,
    },
    Storage::FileSystem::{
        DELETE, FILE_ATTRIBUTE_NOT_CONTENT_INDEXED, FILE_ATTRIBUTE_REPARSE_POINT,
        FILE_DISPOSITION_INFO, FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT,
        FILE_LIST_DIRECTORY, FILE_READ_ATTRIBUTES, FILE_SHARE_READ, FILE_SHARE_WRITE,
        FileDispositionInfo, SetFileAttributesW, SetFileInformationByHandle,
    },
    System::Threading::{OpenProcess, PROCESS_SYNCHRONIZE, WaitForSingleObject},
};

pub(super) const MARKER: &str = ".vectra-private";
const INVALID: ErrorKind = ErrorKind::InvalidData;

// Deny rename/delete while traversing each component. OPEN_REPARSE_POINT
// checks the object itself, including junctions, without following its target.
fn pin(path: &Path) -> io::Result<File> {
    let file = OpenOptions::new()
        // Attribute-only access does not enforce Windows sharing restrictions.
        .access_mode(FILE_LIST_DIRECTORY.0 | FILE_READ_ATTRIBUTES.0)
        .share_mode(FILE_SHARE_READ.0 | FILE_SHARE_WRITE.0)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT.0 | FILE_FLAG_BACKUP_SEMANTICS.0)
        .open(path)?;
    let meta = file.metadata()?;
    if !meta.is_dir() || meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT.0 != 0 {
        return Err(INVALID.into());
    }
    Ok(file)
}

fn create_unindexed(path: &Path) -> io::Result<File> {
    fs::create_dir(path)?;
    let pinned = pin(path)?;
    let name = windows::core::HSTRING::from(path);
    // SAFETY: this is a newly created, pinned directory inside the lease.
    // The attribute is a request to the indexer, not a confidentiality boundary.
    unsafe {
        SetFileAttributesW(&name, FILE_ATTRIBUTE_NOT_CONTENT_INDEXED)?;
    }
    if pinned.metadata()?.file_attributes() & FILE_ATTRIBUTE_NOT_CONTENT_INDEXED.0 == 0 {
        return Err(io::Error::other(
            "O Windows não confirmou a exclusão do índice.",
        ));
    }
    Ok(pinned)
}

fn pin_root(root: &Path, create: bool) -> io::Result<Vec<File>> {
    let mut components = root.components();
    if !matches!(components.next(), Some(Component::Prefix(p)) if matches!(p.kind(), Prefix::Disk(_)))
        || components.next() != Some(Component::RootDir)
        || !components.all(|c| {
            matches!(c, Component::Normal(s) if s.to_str().is_some_and(
                |s| !s.ends_with(['.', ' ']) && !s.contains([':', '\0'])
            ))
        })
        || root.file_name().is_none()
    {
        return Err(INVALID.into());
    }
    let mut pins = Vec::new();
    for path in root
        .ancestors()
        .collect::<Vec<_>>()
        .into_iter()
        .rev()
        .skip(1)
    {
        if create
            && path == root
            && let Err(e) = fs::create_dir(path)
            && e.kind() != ErrorKind::AlreadyExists
        {
            return Err(e);
        }
        pins.push(pin(path)?);
    }
    Ok(pins)
}

fn valid_id(id: &str) -> bool {
    id.len() == 32
        && id
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

fn process(pid: u32) -> windows::core::Result<OwnedHandle> {
    // SAFETY: OpenProcess returns a new non-inheritable handle on success.
    // OwnedHandle is its unique owner and pairs it with CloseHandle.
    unsafe {
        let handle = OpenProcess(PROCESS_SYNCHRONIZE, false, pid)?;
        Ok(OwnedHandle::from_raw_handle(handle.0))
    }
}

pub(super) struct Lease {
    pub dir: PathBuf,
    marker: File,
    browser: Option<OwnedHandle>,
    data_pin: Option<File>,
    pending_pin: Option<File>,
    dir_pin: File,
    _parents: Vec<File>,
}

impl Lease {
    fn acquire(root: &Path, id: &str, create: bool) -> io::Result<Self> {
        if !valid_id(id) {
            return Err(INVALID.into());
        }
        let parents = pin_root(root, create)?;
        let dir = root.join(id);
        if create {
            fs::create_dir(&dir)?;
        }
        let dir_pin = pin(&dir)?;
        let mut marker = OpenOptions::new()
            .read(true)
            .write(true)
            .access_mode(GENERIC_READ.0 | GENERIC_WRITE.0 | DELETE.0)
            .share_mode(0)
            .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT.0)
            .create_new(create)
            .open(dir.join(MARKER))?;
        let meta = marker.metadata()?;
        if !meta.is_file() || meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT.0 != 0 {
            return Err(INVALID.into());
        }
        let signature = format!("VectraHorizon/private/v1/{id}");
        let mut browser = None;
        let mut data_pin = None;
        if create {
            // Commit ownership before WebView2 can write anything.
            marker.write_all(signature.as_bytes())?;
            marker.sync_all()?;
            let data = dir.join("Data");
            data_pin = Some(create_unindexed(&data)?);
        } else {
            let mut record = Vec::new();
            (&marker)
                .take(signature.len() as u64 + 5)
                .read_to_end(&mut record)?;
            let suffix = record.strip_prefix(signature.as_bytes()).ok_or(INVALID)?;
            if !suffix.is_empty() {
                let pid = u32::from_le_bytes(suffix.try_into().map_err(|_| INVALID)?);
                if pid == 0 {
                    return Err(INVALID.into());
                }
                match process(pid) {
                    Ok(handle) => browser = Some(handle),
                    Err(e) if e.code() == ERROR_INVALID_PARAMETER.to_hresult() => {}
                    Err(e) => return Err(io::Error::other(e)),
                }
            }
        }
        Ok(Self {
            dir,
            marker,
            browser,
            data_pin,
            pending_pin: None,
            dir_pin,
            _parents: parents,
        })
    }

    pub fn create(root: &Path, id: &str) -> io::Result<Self> {
        Self::acquire(root, id, true)
    }

    pub fn recover(root: &Path, id: &str) -> io::Result<Self> {
        Self::acquire(root, id, false)
    }

    pub fn data(&self) -> PathBuf {
        self.dir.join("Data")
    }

    pub fn prepare_pending(&mut self) -> io::Result<PathBuf> {
        let pending = self.data().join("Pending");
        self.pending_pin = Some(create_unindexed(&pending)?);
        Ok(pending)
    }

    pub fn record_process(&mut self, pid: u32) -> crate::Result<()> {
        if self.browser.is_some() || pid == 0 {
            return Err("Processo privado inválido".into());
        }
        self.browser = Some(process(pid)?);
        self.marker.write_all(&pid.to_le_bytes())?;
        self.marker.sync_all()?;
        Ok(())
    }

    pub fn ready(&self) -> bool {
        self.browser.as_ref().is_none_or(|handle| {
            // SAFETY: borrowed, live SYNCHRONIZE handle. Only a signaled
            // process is proof of termination, never a timeout or wait error.
            unsafe { WaitForSingleObject(HANDLE(handle.as_raw_handle()), 0) == WAIT_OBJECT_0 }
        })
    }

    fn clear_data(&mut self) -> io::Result<()> {
        let data = self.data();
        self.pending_pin.take();
        self.data_pin.take();
        match pin(&data) {
            Err(e) if e.kind() == ErrorKind::NotFound => return Ok(()),
            other => drop(other?),
        }
        // Only the dedicated subtree is recursive. Windows std does not
        // follow links during remove_dir_all. Keep all its parents pinned.
        fs::remove_dir_all(data)
    }

    fn release(self) -> io::Result<()> {
        let info = FILE_DISPOSITION_INFO { DeleteFile: true };
        // SAFETY: target the still-locked marker by handle, avoiding a
        // close/reopen race. The input struct lives for the synchronous call.
        unsafe {
            SetFileInformationByHandle(
                HANDLE(self.marker.as_raw_handle()),
                FileDispositionInfo,
                std::ptr::from_ref(&info).cast(),
                size_of::<FILE_DISPOSITION_INFO>() as u32,
            )?;
        }
        drop(self.marker);
        drop(self.dir_pin);
        fs::remove_dir(self.dir)
    }
}

pub(super) fn needs_recovery(root: &Path) -> bool {
    match pin_root(root, false) {
        Ok(_pins) => !fs::read_dir(root).is_ok_and(|mut entries| entries.next().is_none()),
        Err(e) => e.kind() != ErrorKind::NotFound,
    }
}

fn recover(root: &Path, pending: &mut Vec<(Lease, Instant)>) -> io::Result<()> {
    let _pins = match pin_root(root, false) {
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(()),
        other => other?,
    };
    let mut failed = false;
    for entry in fs::read_dir(root)? {
        let name = entry?.file_name();
        let Some(id) = name.to_str().filter(|id| valid_id(id)) else {
            continue;
        };
        match Lease::recover(root, id) {
            Ok(lease) => pending.push((lease, Instant::now())),
            Err(e)
                if e.kind() == ErrorKind::NotFound
                    || e.raw_os_error() == Some(ERROR_SHARING_VIOLATION.0 as i32) => {}
            Err(_) => failed = true,
        }
    }
    if failed { Err(INVALID.into()) } else { Ok(()) }
}

// A single worker polls all processes together. Each lease gets a bounded
// wait, including retries after transient file locks. After that we leave its
// marker intact for the next launch and report incomplete cleanup.
pub(super) fn clean(root: &Path, rx: Receiver<Option<Lease>>) -> bool {
    const PROCESS_WAIT: Duration = Duration::from_secs(12);
    const FILE_WAIT: Duration = Duration::from_secs(5);
    const RETRY: Duration = Duration::from_millis(150);
    let mut pending = Vec::new();
    let mut ok = recover(root, &mut pending).is_ok();
    let mut stopping = false;
    loop {
        let mut i = 0;
        while i < pending.len() {
            let (lease, since) = &mut pending[i];
            if lease.ready() {
                // A process that exits near the deadline must not use up
                // the retry budget for transient file locks as well.
                if lease.browser.take().is_some() {
                    *since = Instant::now();
                }
                if lease.clear_data().is_ok() {
                    ok &= pending.swap_remove(i).0.release().is_ok();
                    continue;
                }
            }
            let limit = if lease.browser.is_some() {
                PROCESS_WAIT
            } else {
                FILE_WAIT
            };
            if since.elapsed() >= limit {
                #[cfg(feature = "dev-mcp")]
                eprintln!(
                    "Prazo de limpeza atingido. Processo encerrado = {}",
                    lease.ready()
                );
                pending.swap_remove(i);
                ok = false;
            } else {
                i += 1;
            }
        }
        if stopping {
            if pending.is_empty() {
                return ok;
            }
            std::thread::sleep(RETRY);
        } else {
            let wait = if pending.is_empty() {
                Duration::MAX
            } else {
                RETRY
            };
            match rx.recv_timeout(wait) {
                Ok(Some(lease)) => pending.push((lease, Instant::now())),
                Err(RecvTimeoutError::Timeout) => {}
                Ok(None) | Err(RecvTimeoutError::Disconnected) => {
                    stopping = true;
                }
            }
        }
    }
}
