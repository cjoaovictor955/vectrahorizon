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
    hosts_size: usize,
    hosts_hash: Digest,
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

struct Live {
    rules: Rules,
    saved: bool,
}

impl Stored {
    fn retire(dir: &Path, rules: Rules, handoff: mpsc::SyncSender<Live>) -> Option<Self> {
        if rules.lists != catalog::LISTS.len() || rules.source_hashes.len() != rules.lists {
            return None;
        }
        // A waiter can take the engine before we serialize, hash or write it.
        // No queue: if nobody is waiting, the worker keeps ownership.
        match handoff.try_send(Live {
            rules,
            saved: false,
        }) {
            Err(mpsc::TrySendError::Full(live)) => Self::save(dir, live.rules, handoff),
            Ok(()) | Err(mpsc::TrySendError::Disconnected(_)) => None,
        }
    }
    fn save(dir: &Path, rules: Rules, handoff: mpsc::SyncSender<Live>) -> Option<Self> {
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
        let hosts = rules.hosts.packed();
        let hosts_size = hosts.len();
        if size.checked_add(hosts_size)? > MAX {
            return None;
        }
        let hash = cache_digest(&header, data)?;
        let hosts_hash = digest(hosts)?;
        file.write_all(hosts).ok()?;
        file.write_all(&header).ok()?;
        file.write_all(data).ok()?;
        // With no waiter the zero-capacity send drops the engine immediately.
        let sources = rules.source_hashes.clone();
        let _ = handoff.try_send(Live { rules, saved: true });
        Some(Self {
            file,
            size,
            hash,
            hosts_size,
            hosts_hash,
            sources,
        })
    }
    fn restore(&mut self, sources: impl Iterator<Item = Option<Digest>>) -> Option<Rules> {
        if !sources.eq(self.sources.iter().copied().map(Some)) {
            return None;
        }
        self.file.rewind().ok()?;
        // Both lengths and digests live only in the owning process. Read
        // neither from disk and reject either mismatch before using the pair.
        let mut hosts = Vec::new();
        hosts.try_reserve_exact(self.hosts_size).ok()?;
        (&mut self.file)
            .take(self.hosts_size as u64)
            .read_to_end(&mut hosts)
            .ok()?;
        if hosts.len() != self.hosts_size || digest(&hosts)? != self.hosts_hash {
            return None;
        }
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
            hosts: adblock::filters::atlas::HostIndex::from_packed(hosts),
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
        live: mpsc::Receiver<Live>,
        saved: mpsc::Receiver<Stored>,
    },
    Ready(Stored),
}

#[derive(Default, Clone)]
pub(super) struct Cache(Arc<Mutex<Slot>>);

pub(super) struct Loaded {
    pub(super) rules: Rules,
    pub(super) compiled: bool,
}

impl Cache {
    // Called on the existing filter worker. Never take this lock on the UI thread.
    pub(super) fn load(&self, dir: &Path) -> Loaded {
        let Ok(mut cache) = self.0.try_lock() else {
            return Loaded {
                rules: Rules::compile(catalog::cached(dir)),
                compiled: true,
            };
        };
        // Both paths share the same wait budget. A direct handoff skips
        // reading the file, but the source bytes must still match exactly.
        if let Slot::Saving { live, saved } = &*cache {
            let start = Instant::now();
            let budget = Duration::from_millis(100);
            if let Ok(Live { mut rules, saved }) = live.recv_timeout(budget) {
                if source_digests(dir).eq(rules.source_hashes.iter().copied().map(Some)) {
                    if saved {
                        // Leave the saved copy for the next reopening.
                        rules.source_hashes = Vec::new();
                    } else {
                        // Preserve the digests so the next retirement can save.
                        *cache = Slot::Empty;
                    }
                    return Loaded {
                        rules,
                        compiled: false,
                    };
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
            return Loaded {
                rules,
                compiled: false,
            };
        }
        *cache = Slot::Empty;
        let mut sources = Vec::with_capacity(catalog::LISTS.len());
        let mut rules = Rules::compile(catalog::cached(dir).inspect(|s| {
            if let Some(hash) = digest(s.as_bytes()) {
                sources.push(hash)
            }
        }));
        rules.source_hashes = sources;
        Loaded {
            rules,
            compiled: true,
        }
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
                if let Some(stored) = Stored::retire(&dir, rules, handoff) {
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
        let prepare = || -> crate::Result<_> {
            let mut rules = Rules::compile(bodies());
            rules.source_hashes = bodies()
                .map(|s| digest(s.as_bytes()))
                .collect::<Option<Vec<_>>>()
                .ok_or("SHA-256")?;
            Ok(rules)
        };
        let early = || -> crate::Result<_> {
            // One test-only slot models a receiver already waiting when the
            // worker starts. No DAT should be written in that case.
            let (handoff, live) = mpsc::sync_channel(1);
            let (sender, saved) = mpsc::sync_channel(1);
            assert!(Stored::retire(&dir, prepare()?, handoff).is_none());
            drop(sender);
            Ok(Cache(Arc::new(Mutex::new(Slot::Saving { live, saved }))))
        };
        let pending = || -> crate::Result<_> {
            // Buffer the handoff in this test to place the loader deterministically
            // between serialization and publication of the temporary file.
            let (handoff, live) = mpsc::sync_channel(1);
            let (sender, saved) = mpsc::sync_channel(1);
            let cache = Cache(Arc::new(Mutex::new(Slot::Saving { live, saved })));
            let stored = Stored::save(&dir, prepare()?, handoff).ok_or("gravar cache")?;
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
        let direct = early()?.load(&dir);
        assert!(!direct.compiled);
        assert_eq!(decision(&direct.rules), Decision::Block);
        // Retirement must still be possible after the early transfer.
        let (handoff, _live) = mpsc::sync_channel(0);
        let mut copy = Stored::retire(&dir, direct.rules, handoff).ok_or("gravar depois")?;
        assert!(copy.restore(source_digests(&dir)).is_some());
        drop(copy);
        let resumed = cache.load(&dir).rules;
        assert!(resumed.source_hashes.is_empty());
        assert_eq!(decision(&resumed), Decision::Block);
        sender.send(stored).map_err(|_| "enviar cache")?;
        assert_eq!(decision(&cache.load(&dir).rules), Decision::Block);
        assert_eq!(decision(&cache.load(&dir).rules), Decision::Block);
        // Same size, different bytes. These tiny synthetic sources fail
        // normal catalog validation and cannot keep the old engine alive.
        fs::write(&path, "\"new-tag\"\n||ads1.example.org^")?;
        assert_eq!(decision(&cache.load(&dir).rules), Decision::Allow);
        let changed = early()?.load(&dir);
        assert!(changed.compiled);
        assert_eq!(decision(&changed.rules), Decision::Allow);
        // The exact same edit must invalidate a live engine too.
        let (cache, sender, stored) = pending()?;
        sender.send(stored).map_err(|_| "enviar cache")?;
        assert_eq!(decision(&cache.load(&dir).rules), Decision::Allow);
        for list in catalog::LISTS {
            fs::remove_file(dir.join(list.name))?;
        }
        fs::remove_dir(dir)?;
        Ok(())
    }

    #[test]
    fn atlas_preserves_packed_bytes_for_every_tail_length() {
        // The session format stores uppercase ASCII minus '-' in successive
        // six-bit fields, least significant first. Only the last byte may pad.
        let samples: [(&str, &[u8]); 4] = [
            ("abc.test", b"\x54\x65\x05\x27\x66\x9e"),
            ("abc0.test", b"\x54\x65\x0d\xc1\x89\x99\x27"),
            ("abc-0.test", b"\x54\x65\x01\x43\x70\x62\xe6\x09"),
            ("abc-09.test", b"\x54\x65\x01\x03\x13\x9c\x98\x79\x02"),
        ];
        let padding = "x".repeat(256 * 1024);
        for (host, expected) in samples {
            let rules = Rules::compile([format!("! {padding}\n||{host}^\n")]);
            let packed = rules.hosts.packed();
            let start = u32::from_le_bytes(packed[..4].try_into().unwrap()) as usize;
            // The single rule starts with the token's low half and name length.
            assert_eq!(packed[start + 2] as usize, host.len());
            assert_eq!(&packed[start + 3..], expected, "{host}");
        }
    }

    #[test]
    fn atlas_restores_sparse_and_concentrated_directories() {
        // Atlas is enabled by source size, even with just one eligible rule.
        let mut text = format!("! {}\n||adserver.example.org^\n", "x".repeat(256 * 1024));
        for concentrated in [false, true] {
            if concentrated {
                // One-character labels don't provide additional tokens.
                // Force a block beyond the 12-bit relative offset limit.
                for i in 0..1024 {
                    let labels = (0..10).map(|j| if i & (1 << j) == 0 { "a." } else { "b." });
                    text.push_str("||");
                    text.extend(labels);
                    text.push_str("tracker.example.net^\n");
                }
            }
            let rules = Rules::compile([text.clone()]);
            let packed = rules.hosts.packed();
            if concentrated {
                assert!(packed.len() > 256 * 1024);
            } else {
                assert!(!packed.is_empty() && packed.len() < 160 * 1024);
            }
            let restored = adblock::filters::atlas::HostIndex::from_packed(packed.to_vec());
            for (host, expected) in [
                ("adserver.example.org", true),
                ("sub.adserver.example.org.", true),
                ("other.example.org", false),
                ("xadserver.example.org", false),
                ("b.b.b.b.b.b.b.b.b.b.tracker.example.net", concentrated),
                ("c.b.b.b.b.b.b.b.b.b.tracker.example.net", false),
            ] {
                let req = adblock::request::Request::new(
                    &format!("https://{host}/adserver"),
                    "https://example.net/",
                    "image",
                    "GET",
                )
                .unwrap();
                assert_eq!(restored.matches(&req), expected, "{host}");
            }
        }
    }

    #[test]
    fn atlas_pairs_host_rules_with_the_engine_and_rejects_damage() -> crate::Result<()> {
        let mut lists = vec![String::new(); catalog::LISTS.len()];
        use std::fmt::Write as _;
        for i in 0..13_000 {
            writeln!(lists[0], "||asset-{i}.example.org^")?;
        }
        lists[0].push_str("||keep.example.org^\n||image.example.org^$image\n");
        lists[1].push_str("||keep.example.org^$badfilter\n@@||asset-2.example.org^$image\n");
        lists[2].push_str("||asset-3.example.org^$important\n@@||asset-3.example.org^\n");
        let hashes = || lists.iter().map(|s| digest(s.as_bytes()));
        let mut rules = Rules::compile(lists.iter().cloned());
        assert!(!rules.hosts.packed().is_empty());
        rules.source_hashes = hashes().collect::<Option<Vec<_>>>().ok_or("SHA-256")?;
        let check = |r: &Rules| {
            let run =
                |url, kind| r.decide(url, "https://example.net/", kind, "GET", Policy::Normal);
            assert_eq!(
                run("https://sub.asset-1.example.org./", "image"),
                Decision::Block
            );
            assert_eq!(
                run("https://nasset-1.example.org/", "image"),
                Decision::Allow
            );
            assert_eq!(
                run("https://asset-2.example.org/", "image"),
                Decision::Allow
            );
            assert_eq!(
                run("https://asset-2.example.org/", "script"),
                Decision::Block
            );
            assert_eq!(
                run("https://asset-3.example.org/", "image"),
                Decision::Block
            );
            assert_eq!(run("https://keep.example.org/", "script"), Decision::Allow);
            assert_eq!(run("https://image.example.org/", "script"), Decision::Allow);
            assert_eq!(run("https://image.example.org/", "image"), Decision::Block);
        };
        check(&rules);
        let (tx, _rx) = mpsc::sync_channel(0);
        let mut cache = Stored::retire(&std::env::temp_dir(), rules, tx).ok_or("gravar Atlas")?;
        check(&cache.restore(hashes()).ok_or("restaurar Atlas")?);
        let flip = |c: &mut Stored, offset: u64| -> std::io::Result<()> {
            let mut byte = [0];
            c.file.seek(std::io::SeekFrom::Start(offset))?;
            c.file.read_exact(&mut byte)?;
            c.file.seek(std::io::SeekFrom::Start(offset))?;
            c.file.write_all(&[byte[0] ^ 1])
        };
        for offset in [0, cache.hosts_size as u64 - 1, cache.hosts_size as u64] {
            flip(&mut cache, offset)?;
            assert!(cache.restore(hashes()).is_none());
            flip(&mut cache, offset)?;
            check(&cache.restore(hashes()).ok_or("reler par íntegro")?);
        }
        Ok(())
    }

    #[test]
    fn session_cache_rejects_stale_or_corrupt_data() -> crate::Result<()> {
        let lists = || std::iter::repeat_n("||ads.example.org^".to_string(), catalog::LISTS.len());
        let hashes = || lists().map(|s| digest(s.as_bytes()));
        let mut rules = Rules::compile(lists());
        rules.source_hashes = hashes().collect::<Option<Vec<_>>>().ok_or("SHA-256")?;
        let (handoff, live) = mpsc::sync_channel(0);
        let mut c = Stored::retire(&std::env::temp_dir(), rules, handoff).ok_or("gravar cache")?;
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
