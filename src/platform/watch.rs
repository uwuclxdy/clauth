//! Hears from the system when a file in a folder changes.

use std::{
    ffi::OsStr,
    io,
    path::{Path, PathBuf},
    sync::Arc,
};

use notify::{Config, Event, EventKindMask, RecommendedWatcher, RecursiveMode, Watcher};
use tokio::sync::Notify;

/// Hears about the files in some folders, not about those further down.
#[derive(Debug)]
pub(crate) struct Watch {
    _watcher: RecommendedWatcher,
    changed: Arc<Notify>,
}

impl Watch {
    /// Watches from now on. Of the files in the folders only those count whose name `is_wanted`.
    pub(crate) fn on(
        folders: &[PathBuf],
        is_wanted: impl Fn(&str) -> bool + Send + 'static,
    ) -> io::Result<Self> {
        let changed = Arc::new(Notify::new());
        let tell = Arc::clone(&changed);
        let heard = move |event: notify::Result<Event>| {
            let is_wanted = |path: &PathBuf| {
                path.file_name()
                    .and_then(OsStr::to_str)
                    .is_some_and(&is_wanted)
            };
            // An error means that something may have been missed.
            if event.map_or(true, |event| {
                event.need_rescan() || event.paths.iter().any(is_wanted)
            }) {
                tell.notify_one();
            }
        };
        // Whoever only opens or reads a file changes nothing.
        let config = Config::default().with_event_kinds(EventKindMask::CORE);
        let mut watcher = RecommendedWatcher::new(heard, config).map_err(io::Error::other)?;
        for folder in folders {
            watcher
                .watch(Path::new(folder), RecursiveMode::NonRecursive)
                .map_err(io::Error::other)?;
        }
        Ok(Self {
            _watcher: watcher,
            changed,
        })
    }

    /// Waits for the next change. Several since the last call are one.
    pub(crate) async fn changed(&self) {
        self.changed.notified().await;
    }
}
