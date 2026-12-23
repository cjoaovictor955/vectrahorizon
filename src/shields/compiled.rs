//! Session-only reuse of compiled lists. Never deserialize a file by name.
//! adblock-rust's same-version reader trusts the payload after a fast checksum.
//! Keep the authoritative SHA-256 only in process memory and recheck the owned
//! bytes before handing them to that reader. This is a performance hint only.
use super::{Rules, catalog, neutral};
use std::{
    fs::{File, OpenOptions},
    io::{Read, Seek, Write},
    os::windows::fs::OpenOptionsExt,
    path::{Path, PathBuf},
    sync::{Arc, Mutex, mpsc},
    thread,
    time::Duration,
};
use windows::{
    Win32::{
        Security::Cryptography::{BCRYPT_SHA256_ALG_HANDLE, BCryptHash},
        Storage::FileSystem::FILE_FLAG_DELETE_ON_CLOSE,
    },
    core::GUID,
};

pub(super) type Digest = [u8; 32];
const MAX: usize = 32 << 20;
fn digest(bytes: &[u8]) -> Option<Digest> {
    let mut result = [0; 32];
    // SAFETY: CNG borrows both bounded slices synchronously.
    unsafe {
        BCryptHash(BCRYPT_SHA256_ALG_HANDLE, None, bytes, &mut result)
            .ok()
            .ok()?
    };
    Some(result)
}

struct Stored {
    file: File,
    size: usize,
    hash: Digest,
    sources: Vec<Digest>,
}

fn source_digests(dir: &Path) -> impl Iterator<Item = Option<Digest>> + '_ {
    // A saved engine always covers every list. Check the exact validated
    // bytes in catalog order, ignoring only the ETag. Drop the scratch
    // allocation with the iterator before reading the serialized engine.
    let mut raw = String::new();
    catalog::LISTS.iter().map(move |list| {
        let (_, body) = list.read_parts(&dir.join(list.name), &mut raw)?;
        digest(body.as_bytes())
    })
}

impl Stored {
    fn save(dir: &Path, rules: Rules) -> Option<Self> {
        let sources = rules.source_hashes;
        if sources.len() != catalog::LISTS.len() || rules.lists != sources.len() {
            return None;
        }
        let path = dir.join(format!("compiled-{:032x}.tmp", GUID::new().ok()?.to_u128()));
        let mut file = OpenOptions::new()
            .create_new(true)
            .read(true)
            .write(true)
            .share_mode(0)
            .custom_flags(FILE_FLAG_DELETE_ON_CLOSE.0)
            .open(path)
            .ok()?;
        let data = rules.engine.serialize();
        drop(rules.engine);
        if data.len() > MAX {
            return None;
        }
        let hash = digest(&data)?;
        file.write_all(&data).ok()?;
        Some(Self {
            file,
            size: data.len(),
            hash,
            sources,
        })
    }
    fn restore(&mut self, sources: impl Iterator<Item = Option<Digest>>) -> Option<Rules> {
        if !sources.eq(self.sources.iter().copied().map(Some)) {
            return None;
        }
        self.file.rewind().ok()?;
        let mut data = vec![0; self.size];
        self.file.read_exact(&mut data).ok()?;
        if digest(&data)? != self.hash {
            return None;
        }
        let mut engine = adblock::Engine::default();
        engine.deserialize(&data).ok()?;
        drop(data);
        neutral::install(&mut engine);
        Some(Rules {
            engine,
            lists: self.sources.len(),
            source_hashes: Vec::new(),
        })
    }
}

#[derive(Default)]
enum Slot {
    #[default]
    Empty,
    Saving(mpsc::Receiver<Stored>),
    Ready(Stored),
}

#[derive(Default, Clone)]
pub(super) struct Cache(Arc<Mutex<Slot>>);
impl Cache {
    // Called on the existing filter worker. Never take this lock on the UI thread.
    pub(super) fn load(&self, dir: &Path) -> Rules {
        let Ok(mut cache) = self.0.try_lock() else {
            return Rules::compile(catalog::cached(dir));
        };
        // An immediate reopen can race retirement. Give the writer a
        // bounded head start instead of compiling a second full engine.
        if let Slot::Saving(receiver) = &*cache {
            *cache = receiver
                .recv_timeout(Duration::from_millis(100))
                .map(Slot::Ready)
                .unwrap_or_default();
        }
        if let Slot::Ready(stored) = &mut *cache
            && let Some(rules) = stored.restore(source_digests(dir))
        {
            return rules;
        }
        *cache = Slot::Empty;
        let mut sources = Vec::with_capacity(catalog::LISTS.len());
        let mut rules = Rules::compile(catalog::cached(dir).inspect(|s| {
            if let Some(hash) = digest(s.as_bytes()) {
                sources.push(hash)
            }
        }));
        rules.source_hashes = sources;
        rules
    }

    // Serialize on retirement. The first navigation waits only for the
    // rules themselves, and a session that never retires needs no cache.
    pub(super) fn retire(&mut self, dir: PathBuf, rules: Rules) {
        if rules.source_hashes.len() != catalog::LISTS.len() {
            return;
        }
        let (sender, receiver) = mpsc::sync_channel(1);
        self.0 = Arc::new(Mutex::new(Slot::Saving(receiver)));
        // A failed optimization leaves the next compile on its normal path.
        let _ = thread::Builder::new()
            .name("compactar-filtros".into())
            .spawn(move || {
                if let Some(stored) = Stored::save(&dir, rules) {
                    let _ = sender.send(stored);
                }
            });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::shields::{Decision, Policy};
    use std::fs;

    #[test]
    fn pending_cache_reuses_exact_bodies_and_recompiles_after_an_edit() -> crate::Result<()> {
        let dir = std::env::temp_dir().join(format!("vh-{:032x}", GUID::new()?.to_u128()));
        fs::create_dir(&dir)?;
        let bodies = || (0..catalog::LISTS.len()).map(|i| format!("||ads{i}.example.org^"));
        for (list, body) in catalog::LISTS.iter().zip(bodies()) {
            fs::write(dir.join(list.name), format!("\"tag\"\n{body}"))?;
        }
        let mut rules = Rules::compile(bodies());
        rules.source_hashes = bodies()
            .map(|s| digest(s.as_bytes()))
            .collect::<Option<Vec<_>>>()
            .ok_or("SHA-256")?;
        let stored = Stored::save(&dir, rules).ok_or("gravar cache")?;
        let (sender, receiver) = mpsc::sync_channel(1);
        let cache = Cache(Arc::new(Mutex::new(Slot::Saving(receiver))));
        sender.send(stored).map_err(|_| "enviar cache")?;
        let path = dir.join(catalog::LISTS[0].name);
        fs::write(&path, "\"new-tag\"\n||ads0.example.org^")?;
        let decision = |rules: Rules| {
            rules.decide(
                "https://ads0.example.org/banner",
                "https://example.net/",
                "image",
                "GET",
                Policy::Normal,
            )
        };
        assert_eq!(decision(cache.load(&dir)), Decision::Block);
        assert_eq!(decision(cache.load(&dir)), Decision::Block);
        // Same size, different bytes. These tiny synthetic sources fail
        // normal catalog validation and cannot keep the old engine alive.
        fs::write(&path, "\"new-tag\"\n||ads1.example.org^")?;
        assert_eq!(decision(cache.load(&dir)), Decision::Allow);
        for list in catalog::LISTS {
            fs::remove_file(dir.join(list.name))?;
        }
        fs::remove_dir(dir)?;
        Ok(())
    }

    #[test]
    fn session_cache_rejects_stale_or_corrupt_data() -> crate::Result<()> {
        let lists = || std::iter::repeat_n("||ads.example.org^".to_string(), catalog::LISTS.len());
        let hashes = || lists().map(|s| digest(s.as_bytes()));
        let mut rules = Rules::compile(lists());
        rules.source_hashes = hashes().collect::<Option<Vec<_>>>().ok_or("SHA-256")?;
        let mut c = Stored::save(&std::env::temp_dir(), rules).ok_or("gravar cache")?;
        let restored = c.restore(hashes()).ok_or("restaurar filtros")?;
        assert!(matches!(
            restored.decide(
                "https://ads.example.org/banner",
                "https://example.net/",
                "image",
                "GET",
                Policy::Normal
            ),
            Decision::Block
        ));
        assert!(c.restore(hashes().skip(1)).is_none());
        assert!(c.restore(hashes().map(|_| None)).is_none());
        assert!(
            c.restore(lists().map(|s| digest((s + "!").as_bytes())))
                .is_none()
        );
        c.file.rewind()?;
        c.file.write_all(&[0x5a; 32])?;
        assert!(c.restore(hashes()).is_none());
        Ok(())
    }
}
