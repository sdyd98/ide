//! 파일 감시 (docs/stage1-contract.md 2-3).

use std::path::PathBuf;

use crate::project::Project;

/// 파일 변화. 이름 바꾸기는 Removed + Created로 온다.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FileEvent {
    Changed(PathBuf),
    Created(PathBuf),
    Removed(PathBuf),
}

#[derive(Debug)]
pub enum WatchError {
    Start(String),
}

/// 감시 중인 프로젝트. drop하면 감시가 멈춘다.
pub struct ProjectWatcher {
    _private: (),
}

impl ProjectWatcher {
    /// 100ms 안에 생긴 변화를 묶어서 넘긴다. 무시 규칙에 걸린 경로는 빠진다.
    /// `on_events`는 감시 스레드에서 불린다.
    pub fn start(
        project: &Project,
        on_events: impl Fn(Vec<FileEvent>) + Send + 'static,
    ) -> Result<ProjectWatcher, WatchError> {
        let _ = (project, on_events);
        todo!("1단계: Claude 구현 중 (stage1-engine)")
    }
}
