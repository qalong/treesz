use notify::{Event, EventKind, RecommendedWatcher, RecursiveMode, Watcher};
use std::{
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

#[derive(Debug, PartialEq)]
pub enum Scope {
    All,
    Folder(PathBuf),
}
#[derive(Default)]
struct Changes {
    scope: Option<Scope>,
    first: Option<Instant>,
    last: Option<Instant>,
    count: u64,
    error: Option<String>,
}
impl Changes {
    fn include(&mut self, path: &Path) {
        let Some(parent) = path.parent() else {
            self.scope = Some(Scope::All);
            return;
        };
        match self.scope.as_mut() {
            None => self.scope = Some(Scope::Folder(parent.to_owned())),
            Some(Scope::All) => {}
            Some(Scope::Folder(dir)) => {
                while !parent.starts_with(&dir) {
                    if !dir.pop() {
                        self.scope = Some(Scope::All);
                        break;
                    }
                }
            }
        }
    }
    fn push(&mut self, now: Instant) {
        self.first.get_or_insert(now);
        self.last = Some(now);
        self.count += 1;
    }
    fn ready(&self, now: Instant) -> bool {
        self.last
            .is_some_and(|t| now.duration_since(t) >= Duration::from_millis(850))
            || self
                .first
                .is_some_and(|t| now.duration_since(t) >= Duration::from_secs(5))
    }
}
pub struct Monitor {
    _watcher: RecommendedWatcher,
    pending: Arc<Mutex<Changes>>,
    calibrated: Instant,
    pub count: u64,
}
impl Monitor {
    pub fn start(path: &Path) -> Result<Self, String> {
        let pending = Arc::new(Mutex::new(Changes::default()));
        let events = pending.clone();
        let logs = crate::logging::log_dirs();
        let config = crate::config::Config::path();
        let history = crate::config::config_dir().join("history.jsonl");
        let mut watcher = notify::recommended_watcher(move |result: notify::Result<Event>| {
            let Ok(mut changes) = events.lock() else {
                return;
            };
            match result {
                Ok(event) => {
                    if matches!(event.kind, EventKind::Access(_)) {
                        return;
                    }
                    if !event.need_rescan()
                        && !event.paths.is_empty()
                        && event.paths.iter().all(|p| {
                            p == &history
                                || p == &config
                                || logs.iter().any(|dir| p.starts_with(dir))
                        })
                    {
                        return;
                    }
                    if event.need_rescan() || event.paths.is_empty() {
                        changes.scope = Some(Scope::All)
                    } else {
                        for path in &event.paths {
                            changes.include(path);
                        }
                    }
                    changes.push(Instant::now());
                }
                Err(e) => changes.error = Some(e.to_string()),
            }
        })
        .map_err(|e| e.to_string())?;
        watcher
            .watch(path, RecursiveMode::Recursive)
            .map_err(|e| e.to_string())?;
        Ok(Self {
            _watcher: watcher,
            pending,
            calibrated: Instant::now(),
            count: 0,
        })
    }
    pub fn poll(&mut self, idle: bool) -> Result<Option<Scope>, String> {
        let mut state = self.pending.lock().map_err(|_| "监控已中断")?;
        if let Some(err) = state.error.take() {
            return Err(err);
        }
        let now = Instant::now();
        let due = now.duration_since(self.calibrated) >= Duration::from_secs(600);
        if !idle || (!state.ready(now) && !due) {
            return Ok(None);
        }
        self.count += state.count;
        let scope = if due {
            Scope::All
        } else {
            state.scope.take().unwrap_or(Scope::All)
        };
        *state = Changes::default();
        if scope == Scope::All {
            self.calibrated = now
        }
        Ok(Some(scope))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn merges_siblings_to_their_common_parent() {
        let mut state = Changes::default();
        state.include(Path::new("root/a/b/one"));
        state.include(Path::new("root/a/c/two"));
        assert_eq!(state.scope, Some(Scope::Folder(PathBuf::from("root/a"))));
    }
    #[test]
    fn burst_and_continuous_writes() {
        let mut state = Changes::default();
        let now = Instant::now();
        for i in 0..10 {
            let at = now + Duration::from_millis(500 * i);
            state.push(at);
            assert!(!state.ready(at));
        }
        assert!(state.ready(now + Duration::from_secs(5)));
    }
    #[test]
    fn watches_actual_changes_and_defers_while_busy() {
        let root = std::env::temp_dir().join(format!("treesz-watch-{}", std::process::id()));
        std::fs::create_dir(&root).unwrap();
        let mut watch = Monitor::start(&root).unwrap();
        let file = root.join("监控.txt");
        std::fs::write(&file, b"data").unwrap();
        let start = Instant::now();
        while start.elapsed() < Duration::from_secs(8) {
            assert!(watch.poll(false).unwrap().is_none());
            if watch.poll(true).unwrap().is_some() {
                break;
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        assert!(watch.count > 0);
        drop(watch);
        std::fs::remove_file(file).unwrap();
        std::fs::remove_dir(root).unwrap();
    }
}
