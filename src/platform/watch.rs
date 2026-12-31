//! Hears from the system when a file in a folder changes.

use std::{
    collections::BTreeSet,
    ffi::OsStr,
    io,
    path::{Path, PathBuf},
    sync::{Arc, Mutex, PoisonError},
};

use notify::{Config, Event, EventKindMask, RecommendedWatcher, RecursiveMode, Watcher};
use tokio::sync::Notify;

/// The most changed paths that are remembered. With more of them it is as cheap to look everywhere.
const MOST: usize = 4_096;

/// Whether the folder lies on a drive of the network.
fn is_elsewhere(folder: &Path) -> bool {
    #[cfg(target_os = "linux")]
    {
        // NFS, the three of SMB, 9P, and what a program serves, sshfs among them.
        const KINDS: [i128; 6] = [
            0x6969,
            0x517b,
            0xfe53_4d42,
            0xff53_4d42,
            0x0102_1997,
            0x6573_5546,
        ];
        rustix::fs::statfs(folder).is_ok_and(|about| KINDS.contains(&i128::from(about.f_type)))
    }
    #[cfg(target_os = "macos")]
    {
        const LOCAL: u32 = 0x1000;
        rustix::fs::statfs(folder).is_ok_and(|about| about.f_flags & LOCAL == 0)
    }
    #[cfg(windows)]
    {
        // A path with every link followed begins with `\\?\` on every drive.
        let folder = folder.as_os_str().to_string_lossy();
        let rest = folder.strip_prefix(r"\\?\").unwrap_or(&folder);
        rest.starts_with(r"\\") || rest.starts_with(r"UNC\")
    }
}

/// Hears about the files in some folders.
#[derive(Debug)]
pub(crate) struct Watch {
    _watcher: RecommendedWatcher,
    changed: Arc<Notify>,
    /// `None` once something may have been missed, and where nobody asks for them.
    which: Arc<Mutex<Option<BTreeSet<PathBuf>>>>,
}

impl Watch {
    /// Watches from now on, not what lies further down. Only those files count whose name
    /// `is_wanted`. Which of them changed is not remembered.
    pub(crate) fn on(
        folders: &[PathBuf],
        is_wanted: impl Fn(&str) -> bool + Send + 'static,
    ) -> io::Result<Self> {
        let is_wanted = move |name: &str, _: &Path| is_wanted(name);
        Self::new(folders, RecursiveMode::NonRecursive, None, is_wanted)
    }

    /// Watches from now on, however deep. Only those count for which `is_wanted` holds, with
    /// whether the path is a folder now.
    pub(crate) fn below(
        folders: &[PathBuf],
        is_wanted: impl Fn(&str, bool) -> bool + Send + 'static,
    ) -> io::Result<Self> {
        if folders.iter().any(|folder| is_elsewhere(folder)) {
            // Nobody here hears what another computer writes there.
            return Err(io::ErrorKind::Unsupported.into());
        }
        let is_wanted = move |name: &str, path: &Path| is_wanted(name, path.is_dir());
        let which = Some(BTreeSet::new());
        Self::new(folders, RecursiveMode::Recursive, which, is_wanted)
    }

    fn new(
        folders: &[PathBuf],
        depth: RecursiveMode,
        which: Option<BTreeSet<PathBuf>>,
        is_wanted: impl Fn(&str, &Path) -> bool + Send + 'static,
    ) -> io::Result<Self> {
        let changed = Arc::new(Notify::new());
        let which = Arc::new(Mutex::new(which));
        let (tell, seen) = (Arc::clone(&changed), Arc::clone(&which));
        let heard = move |event: notify::Result<Event>| {
            let mut seen = seen.lock().unwrap_or_else(PoisonError::into_inner);
            let paths = match event {
                Ok(event) if !event.need_rescan() => event.paths,
                // An error means that something may have been missed.
                Ok(_) | Err(_) => {
                    *seen = None;
                    tell.notify_one();
                    return;
                }
            };
            let mut is_news = false;
            for path in paths {
                let name = path.file_name().and_then(OsStr::to_str);
                if name.is_some_and(|name| is_wanted(name, &path)) {
                    is_news = true;
                    if let Some(paths) = &mut *seen {
                        paths.insert(path);
                    }
                }
            }
            seen.take_if(|paths| paths.len() > MOST);
            if is_news {
                tell.notify_one();
            }
        };
        // Whoever only opens or reads a file changes nothing.
        let config = Config::default().with_event_kinds(EventKindMask::CORE);
        let mut watcher = RecommendedWatcher::new(heard, config).map_err(io::Error::other)?;
        for folder in folders {
            watcher
                .watch(Path::new(folder), depth)
                .map_err(io::Error::other)?;
        }
        Ok(Self {
            _watcher: watcher,
            changed,
            which,
        })
    }

    /// Waits for the next change. Several since the last call are one.
    pub(crate) async fn changed(&self) {
        self.changed.notified().await;
    }

    /// What changed since the last call. `None`: anything may have.
    pub(crate) fn take(&self) -> Option<BTreeSet<PathBuf>> {
        let mut which = self.which.lock().unwrap_or_else(PoisonError::into_inner);
        which.replace(BTreeSet::new())
    }
}
