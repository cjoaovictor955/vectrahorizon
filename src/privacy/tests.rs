use super::storage::MARKER;
use super::*;
use std::fs;

struct Temp(PathBuf);

impl Temp {
    fn new() -> Self {
        let path = std::env::temp_dir().join(format!("vh-teste-ã-{}", new_id().unwrap()));
        fs::create_dir(&path).unwrap();
        Self(path)
    }

    fn root(&self) -> PathBuf {
        self.0.join("PrivateSessions")
    }
}

impl Drop for Temp {
    fn drop(&mut self) {
        fs::remove_dir_all(&self.0).unwrap();
    }
}

#[test]
fn private_storage_opts_out_of_content_indexing_before_webview_writes() {
    use std::os::windows::fs::MetadataExt;
    use windows::Win32::Storage::FileSystem::FILE_ATTRIBUTE_NOT_CONTENT_INDEXED;
    let temp = Temp::new();
    let mut lease = Lease::create(&temp.root(), &new_id().unwrap()).unwrap();
    for dir in [lease.data(), lease.prepare_pending().unwrap()] {
        assert_ne!(
            fs::metadata(dir).unwrap().file_attributes() & FILE_ATTRIBUTE_NOT_CONTENT_INDEXED.0,
            0
        );
    }
}

#[test]
fn recovery_preserves_locked_sessions_and_removes_abandoned_data() {
    let temp = Temp::new();
    let active = Lease::create(&temp.root(), &new_id().unwrap()).unwrap();
    let abandoned = Lease::create(&temp.root(), &new_id().unwrap()).unwrap();
    let inactive_path = abandoned.dir.clone();
    fs::write(abandoned.data().join("cache"), b"cache").unwrap();
    drop(abandoned);
    assert!(Sessions::new(temp.root()).finish());
    assert!(active.data().is_dir());
    assert!(!inactive_path.try_exists().unwrap());
    drop(active);
    assert!(Sessions::new(temp.root()).finish());
    assert_eq!(fs::read_dir(temp.root()).unwrap().count(), 0);
}

#[test]
fn recovery_never_uses_a_missing_or_mismatched_marker() {
    let temp = Temp::new();
    let unknown = temp.root().join(new_id().unwrap());
    fs::create_dir_all(unknown.join("Data")).unwrap();
    let lease = Lease::create(&temp.root(), &new_id().unwrap()).unwrap();
    let dir = lease.dir.clone();
    drop(lease);
    fs::rename(dir.join(MARKER), unknown.join(MARKER)).unwrap();
    Sessions::new(temp.root()).finish();
    assert!(dir.join("Data").is_dir());
    assert!(unknown.join("Data").is_dir());
}

#[test]
fn active_process_prevents_removal_even_after_loss_of_marker_lock() {
    let temp = Temp::new();
    let id = new_id().unwrap();
    let mut lease = Lease::create(&temp.root(), &id).unwrap();
    lease.record_process(std::process::id()).unwrap();
    drop(lease);
    let recovered = Lease::recover(&temp.root(), &id).unwrap();
    assert!(!recovered.ready());
    assert!(recovered.data().is_dir());
}

#[test]
fn session_holds_an_exclusive_lock_and_pins_the_folder() {
    let temp = Temp::new();
    let id = new_id().unwrap();
    let lease = Lease::create(&temp.root(), &id).unwrap();
    assert!(Lease::recover(&temp.root(), &id).is_err());
    assert!(fs::rename(&lease.dir, temp.0.join("renamed")).is_err());
    assert!(fs::rename(lease.data(), temp.0.join("replaced")).is_err());
}

#[test]
fn drop_queues_only_the_owned_subtree_and_finish_waits() {
    let temp = Temp::new();
    let mut sessions = Sessions::new(temp.root());
    let tx = sessions.sender().unwrap();
    let lease = Lease::create(&temp.root(), &new_id().unwrap()).unwrap();
    let data = lease.data();
    let sibling = lease.dir.join("unexpected");
    fs::write(&sibling, b"keep").unwrap();
    fs::write(data.join("owned"), b"erase").unwrap();
    drop(Cleanup {
        tx,
        lease: Some(lease),
    });
    assert!(!sessions.finish());
    assert_eq!(fs::read(sibling).unwrap(), b"keep");
    assert!(!data.try_exists().unwrap());
}

#[test]
fn shutdown_rejects_new_sessions_while_retrying_a_locked_file() {
    use std::os::windows::fs::OpenOptionsExt;
    use std::time::{Duration, Instant};

    let temp = Temp::new();
    let mut sessions = Sessions::new(temp.root());
    let tx = sessions.sender().unwrap();
    let lease = Lease::create(&temp.root(), &new_id().unwrap()).unwrap();
    let dir = lease.dir.clone();
    let file = fs::OpenOptions::new()
        .create_new(true)
        .write(true)
        .share_mode(0)
        .open(lease.data().join("busy"))
        .unwrap();
    drop(Cleanup {
        tx,
        lease: Some(lease),
    });
    assert!(!sessions.shutdown_ready());
    assert!(sessions.sender().is_err());
    assert!(dir.join(MARKER).exists());
    drop(file);
    let deadline = Instant::now() + Duration::from_secs(4);
    while !sessions.shutdown_ready() {
        assert!(Instant::now() < deadline, "cleanup worker did not finish");
        thread::sleep(Duration::from_millis(20));
    }
    assert!(sessions.shutdown_ready());
    assert!(sessions.finish());
    assert!(!dir.try_exists().unwrap());
}

#[test]
fn no_private_activity_leaves_no_thread_or_folder() {
    let temp = Temp::new();
    let mut sessions = Sessions::new(temp.root());
    assert!(sessions.worker.is_none());
    assert!(sessions.finish());
    assert!(!temp.root().try_exists().unwrap());
    fs::create_dir(temp.root()).unwrap();
    assert!(Sessions::new(temp.root()).worker.is_none());
}

#[test]
fn invalid_paths_and_noncanonical_ids_are_rejected() {
    let temp = Temp::new();
    for id in ["", "..", "a/b", "0123456789abcdef0123456789abcdeG"] {
        assert!(Lease::create(&temp.root(), id).is_err());
    }
    let id = new_id().unwrap();
    assert!(Lease::create(Path::new("relative"), &id).is_err());
    assert!(Lease::create(&temp.root().join("../other"), &id).is_err());
}
