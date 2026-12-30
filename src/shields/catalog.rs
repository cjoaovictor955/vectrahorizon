//! Fixed desktop subscriptions from Brave's filter_lists/list_catalog.json.
//! No list can cause a second request via redirects, !#include, or metadata.
use super::https::{Client, Fetch, valid_tag};
use std::{
    fs::{self, File},
    io::{self, Read, Write},
    path::Path,
    time::{Duration, Instant, SystemTime},
};
use windows::core::GUID;

pub(super) struct List {
    pub name: &'static str,
    pub url: &'static str,
    marker: &'static str,
    min: usize,
    hours: u64,
}
macro_rules! list {
    ($name:expr,$url:expr,$marker:literal,$min:literal,$hours:literal) => {
        List {
            name: $name,
            url: $url,
            marker: $marker,
            min: $min,
            hours: $hours,
        }
    };
}
macro_rules! ubo {
    ($id:literal,$marker:literal,$min:literal,$hours:literal) => {
        list!(
            concat!("ubo-", $id),
            concat!(
                "https://raw.githubusercontent.com/uBlockOrigin/uAssets/master/filters/",
                $id,
                ".txt"
            ),
            $marker,
            $min,
            $hours
        )
    };
}
pub(super) const LISTS: &[List] = &[
    list!(
        "easylist",
        "https://easylist.to/easylist/easylist.txt",
        "! Title: EasyList",
        800_000,
        24
    ),
    list!(
        "easyprivacy",
        "https://easylist.to/easylist/easyprivacy.txt",
        "! Title: EasyPrivacy",
        550_000,
        24
    ),
    list!(
        "pt-es",
        "https://filters.adtidy.org/extension/ublock/filters/9.txt",
        "AdGuard",
        100_000,
        24
    ),
    list!(
        "brave-specific",
        "https://raw.githubusercontent.com/brave/adblock-lists/master/brave-lists/brave-specific.txt",
        "! Title: Brave Specific",
        2000,
        24
    ),
    list!(
        "brave-social",
        "https://raw.githubusercontent.com/brave/adblock-lists/master/brave-lists/brave-social.txt",
        "! Title: Brave Social",
        200,
        24
    ),
    list!(
        "brave-unbreak",
        "https://raw.githubusercontent.com/brave/adblock-lists/master/brave-unbreak.txt",
        "! Title: Brave Unbreak",
        25000,
        12
    ),
    list!(
        "brave-firstparty",
        "https://raw.githubusercontent.com/brave/adblock-lists/master/brave-lists/brave-firstparty.txt",
        "! Title: Brave Firstparty",
        40000,
        24
    ),
    list!(
        "brave-regional",
        "https://raw.githubusercontent.com/brave/adblock-lists/master/brave-lists/brave-firstparty-regional.txt",
        "! Regional sites",
        10000,
        24
    ),
    list!(
        "urlhaus",
        "https://malware-filter.gitlab.io/malware-filter/urlhaus-filter-agh-online.txt",
        "! Title: Online Malicious URL Blocklist",
        512,
        12
    ),
    ubo!("filters", "! Title: uBlock filters", 100000, 24),
    ubo!("filters-general", "! SECTION:", 120000, 24),
    ubo!("privacy", "Privacy", 35000, 24),
    ubo!("badware", "Badware", 40000, 24),
    ubo!("resource-abuse", "Resource abuse", 1000, 24),
    ubo!("quick-fixes", "Quick fixes", 500, 8),
    ubo!("unbreak", "Unbreak", 45000, 24),
    ubo!("ubo-link-shorteners", "Link shorteners", 15000, 24),
    ubo!("filters-2020", "! Title: uBlock filters (2020)", 20000, 72),
    ubo!("filters-2021", "! Title: uBlock filters (2021)", 20000, 72),
    ubo!("filters-2022", "! Title: uBlock filters (2022)", 20000, 72),
    ubo!("filters-2023", "! Title: uBlock filters (2023)", 20000, 72),
    ubo!("filters-2024", "! Title: uBlock filters (2024)", 20000, 72),
    ubo!("filters-2025", "! Title: uBlock filters (2025)", 20000, 72),
    ubo!("filters-2026", "! Title: uBlock filters (2026)", 5000, 24),
];

struct Stored {
    text: String,
    tag: String,
}
impl List {
    pub fn limit(&self) -> usize {
        (self.min * 8).clamp(256 * 1024, 4 * 1024 * 1024)
    }
    pub fn valid(&self, text: &str) -> bool {
        text.len() >= self.min
            && text.len() <= self.limit()
            && !text.contains('\0')
            && text.trim_start_matches('\u{feff}').starts_with(['[', '!'])
            && text.lines().take(25).any(|l| l.contains(self.marker))
            && text.lines().all(|l| l.len() <= 32768)
            && text
                .lines()
                .filter(|l| !l.is_empty() && !l.starts_with(['!', '[']))
                .take(2)
                .count()
                >= 2
    }
    // Only splits the local file. A caller must validate the body or match
    // its SHA-256 against the exact source already accepted in this session.
    pub(super) fn read_parts<'a>(
        &self,
        file: File,
        raw: &'a mut String,
    ) -> Option<(&'a str, &'a str)> {
        let limit = self.limit() as u64 + 256;
        let size = file.metadata().ok()?.len();
        if size > limit {
            return None;
        }
        raw.clear();
        raw.reserve_exact(size as usize);
        file.take(limit + 1).read_to_string(raw).ok()?;
        if raw.len() as u64 > limit {
            return None;
        }
        raw.split_once('\n')
    }
    fn read(&self, path: &Path) -> Option<Stored> {
        self.read_file(File::open(path).ok()?)
    }
    fn read_file(&self, file: File) -> Option<Stored> {
        let mut raw = String::new();
        let (tag, body) = self.read_parts(file, &mut raw)?;
        if !self.valid(body) {
            return None;
        }
        let start = tag.len() + 1;
        let tag = if valid_tag(tag) {
            tag.to_owned()
        } else {
            String::new()
        };
        raw.drain(..start);
        Some(Stored { text: raw, tag })
    }
    fn remaining(&self, path: &Path) -> Duration {
        let age = fs::metadata(path)
            .and_then(|m| m.modified())
            .ok()
            .and_then(|t| t.elapsed().ok());
        age.map_or(Duration::ZERO, |t| {
            Duration::from_secs(self.hours * 3600).saturating_sub(t)
        })
    }
    fn due(&self, path: &Path) -> bool {
        self.remaining(path).is_zero()
    }
    fn commit(&self, path: &Path, response: Fetch, previous: Option<&Stored>) -> io::Result<bool> {
        match response {
            Fetch::Unchanged if previous.is_some() => {
                File::options()
                    .write(true)
                    .open(path)?
                    .set_modified(SystemTime::now())?;
                Ok(false)
            }
            Fetch::Text { body, tag } if self.valid(&body) => {
                if let Some(old) = previous
                    && body.len() < old.text.len() / 3
                {
                    return Err(io::Error::other("redução anormal da lista"));
                }
                let tag = if valid_tag(&tag) { tag.as_str() } else { "" };
                let temp = path.with_extension(format!("{:032x}.tmp", u128::from(GUID::new()?)));
                let mut f = File::create_new(&temp)?;
                let write = (|| {
                    writeln!(f, "{tag}")?;
                    f.write_all(body.as_bytes())?;
                    f.sync_all()?;
                    drop(f);
                    fs::rename(&temp, path)
                })();
                if write.is_err() {
                    let _ = fs::remove_file(&temp);
                }
                write?;
                Ok(previous.is_none_or(|p| p.text != body))
            }
            _ => Err(io::Error::other("conteúdo inválido")),
        }
    }
}

// VectraTrama. Measure the cost of opening a local list separately from
// decoding, hashing and compiling it. Only a stalled open widens the
// window. No helper ever sees the contents or builds a second engine.
fn ordered_open<T: Send + Sync>(
    count: usize,
    threshold: Duration,
    open: impl Fn(usize) -> T + Sync,
) -> Vec<T> {
    use std::sync::{
        OnceLock,
        atomic::{AtomicUsize, Ordering},
    };
    const LANES: usize = 4;
    let mut files = Vec::with_capacity(count);
    for i in 0..count {
        let start = Instant::now();
        files.push(open(i));
        let remaining = count - files.len();
        if remaining < LANES || start.elapsed() < threshold {
            continue;
        }

        // Only handles are staged, at most one per remaining catalog entry.
        // The original filter worker also drains the queue, so missing
        // threads cannot omit an exception or force a second open.
        let base = files.len();
        let slots: Vec<_> = (0..remaining).map(|_| OnceLock::new()).collect();
        let next = AtomicUsize::new(0);
        let drain = || {
            loop {
                let id = next.fetch_add(1, Ordering::Relaxed);
                let Some(slot) = slots.get(id) else { break };
                slot.get_or_init(|| open(base + id));
            }
        };
        std::thread::scope(|scope| {
            for _ in 1..LANES {
                if std::thread::Builder::new()
                    .name("trama".into())
                    .spawn_scoped(scope, drain)
                    .is_err()
                {
                    break;
                }
            }
            drain();
        });
        files.extend(
            slots
                .into_iter()
                .enumerate()
                .map(|(i, slot)| slot.into_inner().unwrap_or_else(|| open(base + i))),
        );
        break;
    }
    files
}

pub(super) fn cached(dir: &Path) -> impl Iterator<Item = String> {
    let files = ordered_open(LISTS.len(), Duration::from_millis(2), |i| {
        File::open(dir.join(LISTS[i].name)).ok()
    });
    LISTS
        .iter()
        .zip(files)
        .filter_map(|(list, file)| list.read_file(file?).map(|stored| stored.text))
}
pub(super) fn next_check(dir: &Path) -> Duration {
    LISTS
        .iter()
        .map(|list| list.remaining(&dir.join(list.name)))
        .min()
        .unwrap_or_default()
}
#[derive(Default, Debug)]
pub struct Report {
    pub changed: usize,
    pub failed: usize,
    pub checked: usize,
}
pub(super) fn refresh(dir: &Path, force: bool) -> io::Result<Report> {
    fs::create_dir_all(dir)?;
    let mut report = Report::default();
    let start = Instant::now();
    let mut client = None;
    for list in LISTS {
        let path = dir.join(list.name);
        if !force && !list.due(&path) && list.read(&path).is_some() {
            continue;
        }
        if start.elapsed() > Duration::from_secs(90) {
            report.failed += 1;
            continue;
        }
        let client = match &client {
            Some(c) => c,
            None => client.insert(Client::new()?),
        };
        let old = list.read(&path);
        let result = client
            .get(list, old.as_ref().map(|entry| entry.tag.as_str()))
            .and_then(|data| list.commit(&path, data, old.as_ref()));
        report.checked += 1;
        match result {
            Ok(true) => report.changed += 1,
            Ok(false) => {}
            Err(e) => {
                if cfg!(feature = "dev-mcp") {
                    eprintln!("Lista {}: {e}", list.name);
                }
                report.failed += 1
            }
        }
    }
    Ok(report)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn trama_keeps_order_gaps_and_single_open_per_slot() {
        use std::sync::atomic::{AtomicUsize, Ordering};

        for threshold in [Duration::MAX, Duration::ZERO] {
            for size in [0, 1, 4, 5, 7, LISTS.len()] {
                let calls: Vec<_> = (0..size).map(|_| AtomicUsize::new(0)).collect();
                let expected = |i: usize| (i % 3 != 1).then_some(i);
                let actual = ordered_open(size, threshold, |i| {
                    calls[i].fetch_add(1, Ordering::Relaxed);
                    if i == 1 {
                        std::thread::yield_now();
                    }
                    expected(i)
                });
                assert_eq!(actual, (0..size).map(expected).collect::<Vec<_>>());
                assert!(calls.iter().all(|c| c.load(Ordering::Relaxed) == 1));
            }
        }
    }

    #[test]
    fn trama_keeps_validation_on_preopened_handles() -> io::Result<()> {
        let dir = std::env::temp_dir().join(format!("vh-{:032x}", GUID::new().unwrap().to_u128()));
        fs::create_dir(&dir)?;
        let mut expected = Vec::new();
        let mut paths = Vec::new();
        for (i, list) in LISTS.iter().enumerate() {
            if i % 3 == 0 {
                continue;
            }
            let path = dir.join(list.name);
            paths.push(path.clone());
            if i % 3 == 1 {
                fs::write(path, b"tag\ninvalid")?;
                continue;
            }
            let mut body = format!("! {}\n||test{i}.example^\n##.ad{i}\n", list.marker);
            while body.len() < list.min {
                body.push_str("! conteúdo de teste\n");
            }
            fs::write(path, format!("\n{body}"))?;
            expected.push(body);
        }
        assert!(!expected.is_empty());
        assert_eq!(cached(&dir).collect::<Vec<_>>(), expected);
        for file in paths {
            fs::remove_file(file)?;
        }
        fs::remove_dir(dir)
    }

    #[test]
    fn cached_bodies_borrow_one_bounded_buffer() -> io::Result<()> {
        let list = &LISTS[0];
        let path = std::env::temp_dir().join(format!("vh-{:032x}", GUID::new()?.to_u128()));
        let mut raw = String::new();
        let mut f = File::create_new(&path)?;
        f.write_all(b"\"old\"\nfirst body")?;
        assert_eq!(
            list.read_parts(File::open(&path)?, &mut raw),
            Some(("\"old\"", "first body"))
        );
        let buffer = raw.as_ptr();
        fs::write(&path, "\nshort")?;
        assert_eq!(
            list.read_parts(File::open(&path)?, &mut raw),
            Some(("", "short"))
        );
        assert_eq!(raw.as_ptr(), buffer);
        fs::write(&path, "no separator")?;
        assert!(list.read_parts(File::open(&path)?, &mut raw).is_none());
        fs::write(&path, b"\xff\nshort")?;
        assert!(list.read_parts(File::open(&path)?, &mut raw).is_none());
        f.set_len(list.limit() as u64 + 257)?;
        assert!(list.read_parts(File::open(&path)?, &mut raw).is_none());
        drop(f);
        fs::remove_file(path)
    }

    #[test]
    fn missing_and_expired_entries_are_due_without_reading_all_lists() {
        let list = &LISTS[0];
        let path = std::env::temp_dir().join(format!("vh-{:032x}", GUID::new().unwrap().to_u128()));
        assert!(list.due(&path));
        let f = File::create_new(&path).unwrap();
        assert!(list.remaining(&path) > Duration::from_secs(23 * 3600));
        f.set_modified(SystemTime::now() - Duration::from_secs(25 * 3600))
            .unwrap();
        assert!(list.due(&path));
        f.set_modified(SystemTime::now() + Duration::from_secs(60))
            .unwrap();
        assert!(list.due(&path));
        drop(f);
        fs::remove_file(path).unwrap();
    }
    #[test]
    fn failed_refresh_preserves_good_copy() {
        let dir =
            std::env::temp_dir().join(format!("vh-{:032x}", u128::from(GUID::new().unwrap())));
        fs::create_dir(&dir).unwrap();
        let list = List {
            name: "test",
            url: "https://example.org/list",
            marker: "Test",
            min: 10,
            hours: 24,
        };
        let path = dir.join(list.name);
        let body = "! Test\n||ads.example^\n||track.example^".to_owned();
        assert!(
            list.commit(
                &path,
                Fetch::Text {
                    body: body.clone(),
                    tag: "\"ok\"".into()
                },
                None
            )
            .unwrap()
        );
        let old = list.read(&path);
        assert!(!list.due(&path));
        assert!(
            list.commit(
                &path,
                Fetch::Text {
                    body: "<html>server error</html>".into(),
                    tag: String::new()
                },
                old.as_ref()
            )
            .is_err()
        );
        assert!(!list.commit(&path, Fetch::Unchanged, old.as_ref()).unwrap());
        assert_eq!(list.read(&path).unwrap().text, body);
        fs::remove_file(path).unwrap();
        fs::remove_dir(dir).unwrap();
    }
}
