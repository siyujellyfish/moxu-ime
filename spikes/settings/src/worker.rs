//! Polling reload worker prototype. No callback-thread disk reads.
use crate::Store;
use std::{
    io,
    path::PathBuf,
    sync::{mpsc, Arc},
    thread::{self, JoinHandle},
    time::Duration,
};

// The strict source must withdraw authority on every exit, including
// unwind and failure to spawn. Construct before moving into the closure.
struct SourceExit(Option<Arc<Store>>);

impl Drop for SourceExit {
    fn drop(&mut self) {
        if let Some(store) = &self.0 {
            store.withdraw_source();
        }
    }
}

pub struct ReloadWorker {
    stop: mpsc::Sender<()>,
    thread: Option<JoinHandle<()>>,
}

impl ReloadWorker {
    /// Poll a trusted, local regular file. The caller must validate the data
    /// root, ACL and reparse points before launching this prototype.
    /// The worker is the only writer to Store for its lifetime.
    pub fn spawn(store: Arc<Store>, path: PathBuf, interval: Duration) -> io::Result<Self> {
        Self::spawn_inner(store, path, interval, false)
    }

    /// Authorization-sensitive reload. Validate the existing file before
    /// the thread starts; this setup is not a TSF callback. Missing or
    /// corrupt files withdraw authority until a new valid snapshot.
    pub fn spawn_strict(store: Arc<Store>, path: PathBuf, interval: Duration) -> io::Result<Self> {
        Self::spawn_inner(store, path, interval, true)
    }

    fn spawn_inner(
        store: Arc<Store>,
        path: PathBuf,
        interval: Duration,
        strict: bool,
    ) -> io::Result<Self> {
        if interval < Duration::from_millis(50) || interval > Duration::from_secs(60) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "invalid reload interval",
            ));
        }
        if strict {
            store.reload_authorized_file(&path).map_err(|_| {
                io::Error::new(io::ErrorKind::InvalidData, "settings source unavailable")
            })?;
        }
        let exit = SourceExit(strict.then(|| store.clone()));
        let (stop, receiver) = mpsc::channel();
        let thread = thread::Builder::new()
            .name("moxu-settings-reload".into())
            .spawn(move || {
                let _exit = exit;
                loop {
                    // Preserve last-good display values in both modes.
                    if strict {
                        let _ = store.reload_authorized_file(&path);
                    } else {
                        let _ = store.reload_file(&path);
                    }
                    match receiver.recv_timeout(interval) {
                        Err(mpsc::RecvTimeoutError::Timeout) => {}
                        _ => break,
                    }
                }
            })?;
        Ok(Self {
            stop,
            thread: Some(thread),
        })
    }

    /// Shutdown is a worker-owner operation, never a TSF callback.
    /// A filesystem operation in progress may delay join.
    pub fn shutdown(mut self) -> thread::Result<()> {
        let _ = self.stop.send(());
        self.thread.take().expect("worker handle exists").join()
    }
}

impl Drop for ReloadWorker {
    fn drop(&mut self) {
        // Drop requests stop without blocking the caller. Explicit shutdown joins.
        let _ = self.stop.send(());
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Instant;

    const VALID: &str = include_str!("../fixtures/settings.toml");

    fn await_page(store: &Store, page: u8) {
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            if store.snapshot().is_ok_and(|s| s.settings.page_size == page) {
                return;
            }
            assert!(Instant::now() < deadline, "reload deadline");
            thread::sleep(Duration::from_millis(20));
        }
    }

    #[test]
    fn reloads_valid_file_after_invalid_and_missing_versions() {
        let root = std::env::temp_dir().join(format!("moxu-worker-test-{}", std::process::id()));
        std::fs::create_dir(&root).unwrap();
        let path = root.join("settings.toml");
        let store = Arc::new(Store::default());
        let worker =
            ReloadWorker::spawn(store.clone(), path.clone(), Duration::from_millis(50)).unwrap();
        std::fs::write(&path, VALID.replace("page_size = 9", "page_size = 7")).unwrap();
        await_page(&store, 7);
        let old = store.snapshot().unwrap();
        std::fs::write(&path, "page_size =").unwrap();
        thread::sleep(Duration::from_millis(200));
        assert_eq!(store.snapshot().unwrap().revision, old.revision);
        std::fs::remove_file(&path).unwrap();
        thread::sleep(Duration::from_millis(200));
        assert_eq!(store.snapshot().unwrap().settings.page_size, 7);
        std::fs::write(&path, VALID.replace("page_size = 9", "page_size = 5")).unwrap();
        await_page(&store, 5);
        worker.shutdown().unwrap();
        assert_eq!(store.snapshot().unwrap().revision, old.revision + 1);
        assert_eq!(old.settings.page_size, 7);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn strict_source_withdraws_authority_on_unwind() {
        let store = Arc::new(Store::default());
        let original = store.authorized_snapshot().unwrap();
        let exit = SourceExit(Some(store.clone()));
        let result = thread::spawn(move || {
            let _exit = exit;
            panic!("injected source failure");
        })
        .join();
        assert!(result.is_err());
        assert!(store.authorized_snapshot().is_err());
        assert!(Arc::ptr_eq(&original, &store.snapshot().unwrap()));
        assert!(store.reload_bytes(VALID.as_bytes()).unwrap());
        assert!(!Arc::ptr_eq(
            &original,
            &store.authorized_snapshot().unwrap()
        ));
    }

    #[test]
    fn rejects_unbounded_poll_frequency() {
        assert!(ReloadWorker::spawn(
            Arc::new(Store::default()),
            PathBuf::from("unused"),
            Duration::ZERO
        )
        .is_err());
    }
}
