use notify::{Config, Event, EventKind, RecommendedWatcher, RecursiveMode, Watcher};
use std::path::PathBuf;
use std::sync::{
    atomic::{AtomicU64, Ordering},
    Arc, Mutex,
};
use std::time::{Duration, Instant};
use tauri::{AppHandle, Emitter, State};

pub struct FolderWatcherState {
    inner: Mutex<Option<ActiveWatcher>>,
    generation: Arc<AtomicU64>,
}

struct ActiveWatcher {
    _watcher: RecommendedWatcher,
    _path: PathBuf,
}

impl FolderWatcherState {
    pub fn new() -> Self {
        Self {
            inner: Mutex::new(None),
            generation: Arc::new(AtomicU64::new(0)),
        }
    }
}

#[tauri::command]
pub fn watch_folder(
    app: AppHandle,
    state: State<'_, FolderWatcherState>,
    path: Option<String>,
    recursive: Option<bool>,
) -> Result<(), String> {
    let mut guard = state.inner.lock().map_err(|_| "Watcher lock poisoned")?;
    *guard = None;
    let gen = state.generation.fetch_add(1, Ordering::SeqCst) + 1;

    let Some(dir_str) = path else {
        return Ok(());
    };
    let dir = PathBuf::from(&dir_str);
    if !dir.is_dir() {
        return Ok(());
    }

    let last_emit = Arc::new(Mutex::new(Instant::now() - Duration::from_secs(10)));
    let pending = Arc::new(Mutex::new(false));
    let app_clone = app.clone();
    let dir_label = dir_str.clone();
    let gen_ref = Arc::clone(&state.generation);

    let mut watcher = RecommendedWatcher::new(
        move |res: Result<Event, notify::Error>| {
            let Ok(ev) = res else { return };
            let relevant = matches!(
                ev.kind,
                EventKind::Create(_) | EventKind::Remove(_) | EventKind::Modify(_)
            );
            if !relevant {
                return;
            }
            // Ignore our own temporary metadata-write files
            if ev.paths.iter().all(|p| {
                p.file_name()
                    .and_then(|n| n.to_str())
                    .map(|n| n.starts_with('.') && n.contains(".mxtmp-"))
                    .unwrap_or(false)
            }) {
                return;
            }

            let mut pend = match pending.lock() {
                Ok(g) => g,
                Err(_) => return,
            };
            if *pend {
                return;
            }
            *pend = true;
            drop(pend);

            let app2 = app_clone.clone();
            let dir2 = dir_label.clone();
            let pend2 = Arc::clone(&pending);
            let last2 = Arc::clone(&last_emit);
            let gen2 = Arc::clone(&gen_ref);

            std::thread::spawn(move || {
                std::thread::sleep(Duration::from_millis(320));
                if gen2.load(Ordering::SeqCst) != gen {
                    return;
                }
                if let Ok(mut p) = pend2.lock() {
                    *p = false;
                }
                if let Ok(mut l) = last2.lock() {
                    *l = Instant::now();
                }
                let _ = app2.emit("folder-changed", dir2);
            });
        },
        Config::default(),
    )
    .map_err(|e| format!("Failed to initialize folder watcher: {e}"))?;

    let mode = if recursive.unwrap_or(false) {
        RecursiveMode::Recursive
    } else {
        RecursiveMode::NonRecursive
    };
    watcher
        .watch(&dir, mode)
        .map_err(|e| format!("Failed to watch folder: {e}"))?;

    *guard = Some(ActiveWatcher {
        _watcher: watcher,
        _path: dir,
    });
    Ok(())
}
