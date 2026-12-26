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
    time::{Duration, Instant},
};
use windows::{
    Win32::{
        Security::Cryptography::{
            BCRYPT_HASH_HANDLE, BCRYPT_SHA256_ALG_HANDLE, BCryptCreateHash, BCryptFinishHash,
            BCryptHash, BCryptHashData,
        },
        Storage::FileSystem::{FILE_FLAG_DELETE_ON_CLOSE, FILE_SHARE_DELETE, FILE_SHARE_READ},
    },
    core::{GUID, Owned},
};

pub(super) type Digest = [u8; 32];
const MAX: usize = 32 << 20;
const CHUNK: usize = 128 << 10;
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

// Same SHA-256 as the contiguous DAT, including the entire header.
fn cache_digest(header: &[u8], data: &[u8]) -> Option<Digest> {
    let mut result = [0; 32];
    // SAFETY: CNG borrows two bounded slices synchronously. Owned destroys
    // the new hash even on an early return, before either borrow ends.
    unsafe {
        let mut handle = BCRYPT_HASH_HANDLE::default();
        BCryptCreateHash(BCRYPT_SHA256_ALG_HANDLE, &mut handle, None, None, 0)
            .ok()
            .ok()?;
        let hash = Owned::new(handle);
        BCryptHashData(*hash, header, 0).ok().ok()?;
        BCryptHashData(*hash, data, 0).ok().ok()?;
        BCryptFinishHash(*hash, &mut result, 0).ok().ok()?;
    }
    Some(result)
}

struct Stored {
    file: File,
    size: usize,
    hash: Digest,
    sources: Vec<Digest>,
}

fn source_digest(list: &catalog::List, path: &Path, buf: &mut [u8]) -> Option<Digest> {
    // Deny in-place writes while reading the exact length. Catalog updates
    // can still atomically replace the directory entry.
    let mut file = OpenOptions::new()
        .read(true)
        .share_mode((FILE_SHARE_READ | FILE_SHARE_DELETE).0)
        .open(path)
        .ok()?;
    let size = usize::try_from(file.metadata().ok()?.len()).ok()?;
    if size > list.limit() + 256 {
        return None;
    }
    let first = size.min(buf.len());
    file.read_exact(&mut buf[..first]).ok()?;
    // Catalog ETags fit in 256 bytes. Only the tag is excluded from the
    // digest. A match proves the entire body was already accepted as UTF-8,
    // including code points spanning chunks.
    let end = buf[..first.min(256)].iter().position(|&b| b == b'\n')?;
    std::str::from_utf8(&buf[..end]).ok()?;
    let body = &buf[end + 1..first];
    if first == size {
        return digest(body);
    }
    let mut result = [0; 32];
    let mut remaining = size - first;
    // SAFETY: CNG owns the hash state. Owned destroys it on every exit.
    // Each bounded slice is borrowed synchronously until BCrypt returns.
    unsafe {
        let mut handle = BCRYPT_HASH_HANDLE::default();
        BCryptCreateHash(BCRYPT_SHA256_ALG_HANDLE, &mut handle, None, None, 0)
            .ok()
            .ok()?;
        let hash = Owned::new(handle);
        BCryptHashData(*hash, body, 0).ok().ok()?;
        while remaining != 0 {
            let n = remaining.min(buf.len());
            file.read_exact(&mut buf[..n]).ok()?;
            BCryptHashData(*hash, &buf[..n], 0).ok().ok()?;
            remaining -= n;
        }
        BCryptFinishHash(*hash, &mut result, 0).ok().ok()?;
    }
    Some(result)
}

fn source_digests(dir: &Path) -> impl Iterator<Item = Option<Digest>> + '_ {
    // Drop the single shared scratch buffer before loading the saved engine.
    let mut buf = vec![0; CHUNK];
    catalog::LISTS
        .iter()
        .map(move |list| source_digest(list, &dir.join(list.name), &mut buf))
}

impl Stored {
    fn save(dir: &Path, rules: Rules, handoff: mpsc::SyncSender<Rules>) -> Option<Self> {
        if rules.lists != catalog::LISTS.len() || rules.source_hashes.len() != rules.lists {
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
        let (header, data) = rules.engine.serialized_parts();
        let size = header.len().checked_add(data.len())?;
        if size > MAX {
            return None;
        }
        let hash = cache_digest(&header, data)?;
        file.write_all(&header).ok()?;
        file.write_all(data).ok()?;
        // With no waiter the zero-capacity send drops the engine immediately.
        let sources = rules.source_hashes.clone();
        let _ = handoff.try_send(rules);
        Some(Self {
            file,
            size,
            hash,
            sources,
        })
    }
    fn restore(&mut self, sources: impl Iterator<Item = Option<Digest>>) -> Option<Rules> {
        if !sources.eq(self.sources.iter().copied().map(Some)) {
            return None;
        }
        self.file.rewind().ok()?;
        // Read into spare capacity instead of zeroing a full engine first.
        // One extra byte detects an unexpected suffix without growing the Vec.
        let mut data = Vec::new();
        data.try_reserve_exact(self.size + 1).ok()?;
        (&mut self.file)
            .take(self.size as u64 + 1)
            .read_to_end(&mut data)
            .ok()?;
        if data.len() != self.size || digest(&data)? != self.hash {
            return None;
        }
        let mut engine = adblock::Engine::default();
        // Transfer the authenticated allocation. The local adblock reader
        // can realign its FlatBuffer in place without retaining a spare engine.
        engine.deserialize_owned(data).ok()?;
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
    Saving {
        live: mpsc::Receiver<Rules>,
        saved: mpsc::Receiver<Stored>,
    },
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
        // Both paths share the same wait budget. A direct handoff skips
        // reading the file, but the source bytes must still match exactly.
        if let Slot::Saving { live, saved } = &*cache {
            let start = Instant::now();
            let budget = Duration::from_millis(100);
            if let Ok(mut rules) = live.recv_timeout(budget) {
                let sources = std::mem::take(&mut rules.source_hashes);
                if source_digests(dir).eq(sources.into_iter().map(Some)) {
                    // Leave the saved copy for the next reopening.
                    return rules;
                }
                *cache = Slot::Empty;
            } else {
                *cache = saved
                    .recv_timeout(budget.saturating_sub(start.elapsed()))
                    .map(Slot::Ready)
                    .unwrap_or_default();
            }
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
        let (handoff, live) = mpsc::sync_channel(0);
        let (sender, saved) = mpsc::sync_channel(1);
        self.0 = Arc::new(Mutex::new(Slot::Saving { live, saved }));
        // A failed optimization leaves the next compile on its normal path.
        let _ = thread::Builder::new()
            .name("compactar-filtros".into())
            .spawn(move || {
                if let Some(stored) = Stored::save(&dir, rules, handoff) {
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
    #[expect(
        deprecated,
        reason = "The public 0.13.7 reader must preserve legacy tags even though Vectra sets none"
    )]
    fn owned_restore_matches_borrowed_and_rejects_damage_before_installing() {
        let rules = Rules::compile(["||ads.example.org^\nexample.org##.banner".to_owned()]);
        let bytes = rules.engine.serialize();
        let mut borrowed = adblock::Engine::default();
        borrowed.deserialize(&bytes).unwrap();
        let mut owned = adblock::Engine::default();
        owned.enable_tags(&["local"]);
        owned.deserialize_owned(bytes.clone()).unwrap();
        assert_eq!(owned.serialize(), borrowed.serialize());
        assert!(owned.tag_exists("local"));
        // 0.13.7 DAT: magic + format + checksum precede the crate version.
        // A different crate version must still use the FlatBuffer verifier.
        let mut different_version = bytes.clone();
        different_version[4 + 1 + 8] ^= 1;
        owned.deserialize_owned(different_version).unwrap();
        assert_eq!(owned.serialize(), bytes);
        let mut damaged = bytes.clone();
        *damaged.last_mut().unwrap() ^= 1;
        for invalid in [Vec::new(), bytes[..10].to_vec(), damaged] {
            assert!(owned.deserialize_owned(invalid).is_err());
            assert_eq!(owned.serialize(), bytes);
            assert!(owned.tag_exists("local"));
        }
    }

    #[test]
    fn split_cache_matches_the_owned_dat_and_cosmetic_lookups() {
        let text = (0..200)
            .map(|i| format!("##.class{i}\n###id{i}\n##.box{i} > .promo\n###wrap{i} > a\n"))
            .collect::<String>();
        let rules = Rules::compile([text]);
        let expected = rules.engine.serialize();
        let (prefix, payload) = rules.engine.serialized_parts();
        assert_eq!(prefix.len(), 29);
        assert_eq!(&expected[..prefix.len()], &prefix);
        assert_eq!(&expected[prefix.len()..], payload);
        let hash = cache_digest(&prefix, payload).expect("hash of split DAT");
        assert_eq!(hash, digest(&expected).expect("hash of contiguous DAT"));
        let mut restored = adblock::Engine::default();
        restored.deserialize_owned(expected).unwrap();
        for engine in [&rules.engine, &restored] {
            let selectors = engine.hidden_class_id_selectors(
                ["class0", "class199", "box27", "absent"],
                ["id100", "wrap42"],
                &Default::default(),
            );
            for pattern in [".class0", ".class199", ".box27", "#id100", "#wrap42"] {
                assert!(
                    selectors.iter().any(|s| s.starts_with(pattern)),
                    "{pattern}"
                );
            }
            assert_eq!(selectors.len(), 5);
        }
    }

    #[test]
    fn source_hash_covers_exact_bytes_across_chunks_and_enforces_file_limit() -> crate::Result<()> {
        let list = &catalog::LISTS[0];
        let path = std::env::temp_dir().join(format!("vh-{:032x}", GUID::new()?.to_u128()));
        let mut scratch = vec![0; CHUNK];
        let mut body = "a".repeat(CHUNK - 2);
        body.push_str("á\n! linha\r\n");
        body.push_str(&"z".repeat(CHUNK));
        let expected = digest(body.as_bytes()).ok_or("SHA-256")?;
        let mut file = File::create_new(&path)?;
        // A multibyte character straddles the first chunk boundary.
        write!(file, "\n{body}")?;
        let mut hash = || source_digest(list, &path, &mut scratch);
        assert_eq!(hash(), None); // writer still active
        drop(file);
        assert_eq!(hash(), Some(expected));
        fs::write(&path, format!("\"tag\"\n{body}"))?;
        assert_eq!(hash(), Some(expected));
        body.pop();
        body.push('x');
        fs::write(&path, format!("\"tag\"\n{body}"))?;
        assert_ne!(hash().ok_or("resumo alterado")?, expected);
        fs::write(&path, b"\xff\nbody")?;
        assert_eq!(hash(), None);
        fs::write(&path, b"no separator")?;
        assert_eq!(hash(), None);
        fs::write(&path, b"\n")?;
        let limit = list.limit() as u64 + 256;
        let resize = |size| OpenOptions::new().write(true).open(&path)?.set_len(size);
        resize(limit)?;
        assert!(hash().is_some());
        resize(limit + 1)?;
        assert_eq!(hash(), None);
        fs::remove_file(&path)?;
        assert_eq!(hash(), None);
        Ok(())
    }

    #[test]
    fn pending_cache_reuses_exact_bodies_and_recompiles_after_an_edit() -> crate::Result<()> {
        let dir = std::env::temp_dir().join(format!("vh-{:032x}", GUID::new()?.to_u128()));
        fs::create_dir(&dir)?;
        let bodies = || (0..catalog::LISTS.len()).map(|i| format!("||ads{i}.example.org^"));
        for (list, body) in catalog::LISTS.iter().zip(bodies()) {
            fs::write(dir.join(list.name), format!("\"tag\"\n{body}"))?;
        }
        let pending = || -> crate::Result<_> {
            let mut rules = Rules::compile(bodies());
            rules.source_hashes = bodies()
                .map(|s| digest(s.as_bytes()))
                .collect::<Option<Vec<_>>>()
                .ok_or("SHA-256")?;
            // Buffer the handoff in this test to place the loader deterministically
            // between serialization and publication of the temporary file.
            let (handoff, live) = mpsc::sync_channel(1);
            let (sender, saved) = mpsc::sync_channel(1);
            let cache = Cache(Arc::new(Mutex::new(Slot::Saving { live, saved })));
            let stored = Stored::save(&dir, rules, handoff).ok_or("gravar cache")?;
            Ok((cache, sender, stored))
        };
        let (cache, sender, stored) = pending()?;
        let path = dir.join(catalog::LISTS[0].name);
        fs::write(&path, "\"new-tag\"\n||ads0.example.org^")?;
        let decision = |rules: &Rules| {
            rules.decide(
                "https://ads0.example.org/banner",
                "https://example.net/",
                "image",
                "GET",
                Policy::Normal,
            )
        };
        let resumed = cache.load(&dir);
        assert!(resumed.source_hashes.is_empty());
        assert_eq!(decision(&resumed), Decision::Block);
        sender.send(stored).map_err(|_| "enviar cache")?;
        assert_eq!(decision(&cache.load(&dir)), Decision::Block);
        assert_eq!(decision(&cache.load(&dir)), Decision::Block);
        // Same size, different bytes. These tiny synthetic sources fail
        // normal catalog validation and cannot keep the old engine alive.
        fs::write(&path, "\"new-tag\"\n||ads1.example.org^")?;
        assert_eq!(decision(&cache.load(&dir)), Decision::Allow);
        // The exact same edit must invalidate a live engine too.
        let (cache, sender, stored) = pending()?;
        sender.send(stored).map_err(|_| "enviar cache")?;
        assert_eq!(decision(&cache.load(&dir)), Decision::Allow);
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
        let (handoff, live) = mpsc::sync_channel(0);
        let mut c = Stored::save(&std::env::temp_dir(), rules, handoff).ok_or("gravar cache")?;
        // With no simultaneous reader the idle cache must retain no engine.
        assert!(matches!(
            live.try_recv(),
            Err(mpsc::TryRecvError::Disconnected)
        ));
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
        // Reject trailing bytes, even if the complete prefix is authentic.
        c.file.set_len(c.size as u64 + 1)?;
        assert!(c.restore(hashes()).is_none());
        c.file.set_len(c.size as u64)?;
        assert!(c.restore(hashes()).is_some());
        c.file.rewind()?;
        c.file.write_all(&[0x5a; 32])?;
        assert!(c.restore(hashes()).is_none());
        c.file.set_len(c.size as u64 - 1)?;
        assert!(c.restore(hashes()).is_none());
        Ok(())
    }
}
