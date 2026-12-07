use std::collections::HashSet;
use std::fmt;
use std::path::PathBuf;
use std::time::Duration;

use notify_debouncer_full::notify::event::{ModifyKind, RenameMode};
use notify_debouncer_full::notify::{Event, EventKind, RecommendedWatcher, RecursiveMode};
use notify_debouncer_full::{DebounceEventResult, Debouncer, RecommendedCache, new_debouncer};

use crate::project::Project;

const DEBOUNCE: Duration = Duration::from_millis(50);

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum FileEvent {
    Changed(PathBuf),
    Created(PathBuf),
    Removed(PathBuf),
    Rescan(PathBuf),
}

impl FileEvent {
    pub fn path(&self) -> &PathBuf {
        match self {
            FileEvent::Changed(p)
            | FileEvent::Created(p)
            | FileEvent::Removed(p)
            | FileEvent::Rescan(p) => p,
        }
    }
}

#[derive(Debug)]
pub enum WatchError {
    Start(String),
}

impl fmt::Display for WatchError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            WatchError::Start(why) => write!(f, "파일 감시를 시작하지 못함: {why}"),
        }
    }
}

impl std::error::Error for WatchError {}

pub struct ProjectWatcher {
    _debouncer: Debouncer<RecommendedWatcher, RecommendedCache>,
}

impl ProjectWatcher {
    pub fn start(
        project: &Project,
        on_events: impl Fn(Vec<FileEvent>) + Send + 'static,
    ) -> Result<ProjectWatcher, WatchError> {
        let filter = project.clone();
        let mut debouncer = new_debouncer(DEBOUNCE, None, move |result: DebounceEventResult| {
            let Ok(events) = result else {
                return;
            };
            let out = file_events(&filter, events.iter().map(|e| &e.event));
            if !out.is_empty() {
                on_events(out);
            }
        })
        .map_err(|e| WatchError::Start(e.to_string()))?;
        debouncer
            .watch(project.root(), RecursiveMode::Recursive)
            .map_err(|e| WatchError::Start(e.to_string()))?;
        Ok(ProjectWatcher {
            _debouncer: debouncer,
        })
    }
}

fn file_events<'a>(
    project: &Project,
    events: impl IntoIterator<Item = &'a Event>,
) -> Vec<FileEvent> {
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    for event in events {
        let converted = if event.need_rescan() {
            vec![FileEvent::Rescan(project.root().to_path_buf())]
        } else {
            convert(&event.kind, &event.paths)
                .into_iter()
                .filter(|e| !project.is_ignored(e.path(), e.path().is_dir()))
                .collect()
        };
        for file_event in converted {
            if seen.insert(file_event.clone()) {
                out.push(file_event);
            }
        }
    }
    out
}

fn convert(kind: &EventKind, paths: &[PathBuf]) -> Vec<FileEvent> {
    let exists_or = |p: &PathBuf, present: fn(PathBuf) -> FileEvent| {
        if p.exists() {
            present(p.clone())
        } else {
            FileEvent::Removed(p.clone())
        }
    };
    match kind {
        EventKind::Create(_) => paths
            .iter()
            .map(|p| exists_or(p, FileEvent::Created))
            .collect(),
        EventKind::Remove(_) => paths.iter().cloned().map(FileEvent::Removed).collect(),
        EventKind::Modify(ModifyKind::Name(RenameMode::Both)) if paths.len() == 2 => vec![
            FileEvent::Removed(paths[0].clone()),
            exists_or(&paths[1], FileEvent::Created),
        ],
        EventKind::Modify(ModifyKind::Name(RenameMode::From)) => {
            paths.iter().cloned().map(FileEvent::Removed).collect()
        }
        EventKind::Modify(ModifyKind::Name(_)) => paths
            .iter()
            .map(|p| exists_or(p, FileEvent::Created))
            .collect(),
        EventKind::Modify(_) | EventKind::Any | EventKind::Other => paths
            .iter()
            .map(|p| exists_or(p, FileEvent::Changed))
            .collect(),
        EventKind::Access(_) => Vec::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc;
    use std::time::Instant;

    fn wait_for(
        rx: &mpsc::Receiver<Vec<FileEvent>>,
        seen: &mut Vec<FileEvent>,
        want: impl Fn(&FileEvent) -> bool,
    ) -> bool {
        let deadline = Instant::now() + Duration::from_secs(10);
        while let Some(left) = deadline.checked_duration_since(Instant::now()) {
            match rx.recv_timeout(left) {
                Ok(batch) => {
                    let hit = batch.iter().any(&want);
                    seen.extend(batch);
                    if hit {
                        return true;
                    }
                }
                Err(_) => return false,
            }
        }
        false
    }

    #[test]
    fn lost_events_become_one_rescan_of_the_root() {
        let dir = tempfile::tempdir().unwrap();
        let project = Project::open(dir.path()).unwrap();
        let file = project.root().join("a.cpp");
        std::fs::write(&file, "x").unwrap();
        let rescan = || {
            Event::new(EventKind::Other)
                .set_flag(notify_debouncer_full::notify::event::Flag::Rescan)
        };
        let changed = Event::new(EventKind::Modify(ModifyKind::Any)).add_path(file.clone());
        let events = [rescan(), changed, rescan()];
        assert_eq!(
            file_events(&project, &events),
            [
                FileEvent::Rescan(project.root().to_path_buf()),
                FileEvent::Changed(file),
            ]
        );
    }

    #[test]
    fn convert_rename_both() {
        let dir = tempfile::tempdir().unwrap();
        let from = dir.path().join("a.cpp");
        let to = dir.path().join("b.cpp");
        std::fs::write(&to, "x").unwrap();
        let events = convert(
            &EventKind::Modify(ModifyKind::Name(RenameMode::Both)),
            &[from.clone(), to.clone()],
        );
        assert_eq!(events, [FileEvent::Removed(from), FileEvent::Created(to)]);
    }

    #[test]
    fn reports_changes_and_skips_ignored() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("src")).unwrap();
        std::fs::create_dir_all(dir.path().join("x64")).unwrap();
        let file = dir.path().join("src/Session.cpp");
        std::fs::write(&file, "int a;").unwrap();
        let project = Project::open(dir.path()).unwrap();
        let file = project.root().join("src/Session.cpp");

        let (tx, rx) = mpsc::channel();
        let _watcher = ProjectWatcher::start(&project, move |batch| {
            let _ = tx.send(batch);
        })
        .unwrap();
        std::thread::sleep(Duration::from_millis(300));

        std::fs::write(project.root().join("x64/GameServer.obj"), "obj").unwrap();
        std::fs::write(&file, "int a; int b;").unwrap();
        let mut seen = Vec::new();
        assert!(
            wait_for(&rx, &mut seen, |e| e.path() == &file),
            "소스 파일 변화가 오지 않음"
        );

        std::fs::remove_file(&file).unwrap();
        assert!(
            wait_for(&rx, &mut seen, |e| *e == FileEvent::Removed(file.clone())),
            "지운 파일이 Removed로 오지 않음"
        );

        seen.extend(rx.try_iter().flatten());
        assert!(
            seen.iter()
                .all(|e| !e.path().to_string_lossy().contains("x64")),
            "무시할 경로가 섞임: {seen:?}"
        );
    }
}
