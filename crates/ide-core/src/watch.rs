//! 파일 감시 (docs/stage1-contract.md 2-3).
//!
//! LLM이 파일을 고치면 화면이 조용히 다시 읽을 수 있게 변화를 알려 준다.
//! 100ms 안에 생긴 변화는 묶어서 한 번에 넘기고, 무시 규칙(빌드 산출물 등)에 걸린 경로는 뺀다.
//!
//! 주의 (화면 쪽):
//! - 에디터와 LLM 도구는 보통 "임시 파일에 쓰고 바꿔치기"로 저장한다. 그러면 운영체제에 따라
//!   열린 파일에 `Changed` 대신 `Created`가 올 수 있다. **열린 파일에 `Created`가 와도 다시 읽는다.**
//! - 이 IDE가 직접 저장해도 이벤트가 온다. 내용이 같으면 다시 읽어도 화면은 그대로다.

use std::collections::HashSet;
use std::fmt;
use std::path::PathBuf;
use std::time::Duration;

use notify_debouncer_full::notify::event::{ModifyKind, RenameMode};
use notify_debouncer_full::notify::{EventKind, RecommendedWatcher, RecursiveMode};
use notify_debouncer_full::{DebounceEventResult, Debouncer, RecommendedCache, new_debouncer};

use crate::project::Project;

/// 묶음 처리 시간.
const DEBOUNCE: Duration = Duration::from_millis(100);

/// 파일 변화. 이름 바꾸기는 Removed + Created로 온다.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum FileEvent {
    Changed(PathBuf),
    Created(PathBuf),
    Removed(PathBuf),
}

impl FileEvent {
    pub fn path(&self) -> &PathBuf {
        match self {
            FileEvent::Changed(p) | FileEvent::Created(p) | FileEvent::Removed(p) => p,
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

/// 감시 중인 프로젝트. drop하면 감시가 멈춘다.
pub struct ProjectWatcher {
    _debouncer: Debouncer<RecommendedWatcher, RecommendedCache>,
}

impl ProjectWatcher {
    /// 100ms 안에 생긴 변화를 묶어서 넘긴다. 무시 규칙에 걸린 경로는 빠진다.
    /// `on_events`는 감시 스레드에서 불린다. 빈 묶음은 넘기지 않는다.
    pub fn start(
        project: &Project,
        on_events: impl Fn(Vec<FileEvent>) + Send + 'static,
    ) -> Result<ProjectWatcher, WatchError> {
        let filter = project.clone();
        let mut debouncer = new_debouncer(DEBOUNCE, None, move |result: DebounceEventResult| {
            let Ok(events) = result else {
                // 감시 오류(예: 너무 많은 파일)는 지금은 버린다. 화면은 다음 변화부터 다시 받는다.
                return;
            };
            let mut out = Vec::new();
            let mut seen = HashSet::new();
            for event in events {
                for file_event in convert(&event.event.kind, &event.event.paths) {
                    let path = file_event.path();
                    let is_dir = path.is_dir();
                    if filter.is_ignored(path, is_dir) {
                        continue;
                    }
                    if seen.insert(file_event.clone()) {
                        out.push(file_event);
                    }
                }
            }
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

/// 운영체제 이벤트를 [`FileEvent`]로 바꾼다.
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
        EventKind::Modify(ModifyKind::Name(_)) => {
            // To 또는 어느 쪽인지 모르는 이름 바꾸기: 지금 있으면 생긴 것, 없으면 사라진 것.
            paths
                .iter()
                .map(|p| exists_or(p, FileEvent::Created))
                .collect()
        }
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

    /// `want`를 만족하는 이벤트가 올 때까지 기다린다 (최대 10초). 받은 이벤트는 모두 `seen`에 쌓는다.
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
        // 감시가 자리 잡을 시간 (macOS FSEvents).
        std::thread::sleep(Duration::from_millis(300));

        // 빌드 폴더 변화는 오지 않아야 하고, 소스 변화는 와야 한다.
        std::fs::write(project.root().join("x64/GameServer.obj"), "obj").unwrap();
        std::fs::write(&file, "int a; int b;").unwrap();
        let mut seen = Vec::new();
        assert!(
            wait_for(&rx, &mut seen, |e| e.path() == &file),
            "소스 파일 변화가 오지 않음"
        );

        // 지운 파일은 Removed로 온다.
        std::fs::remove_file(&file).unwrap();
        assert!(
            wait_for(&rx, &mut seen, |e| *e == FileEvent::Removed(file.clone())),
            "지운 파일이 Removed로 오지 않음"
        );

        // 받은 것 전부에 x64 아래 경로는 없어야 한다.
        seen.extend(rx.try_iter().flatten());
        assert!(
            seen.iter()
                .all(|e| !e.path().to_string_lossy().contains("x64")),
            "무시할 경로가 섞임: {seen:?}"
        );
    }
}
