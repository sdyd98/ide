//! 검토 기준점과 바뀐 파일 목록 (docs/stage2-contract.md 3-1).
//!
//! 프로젝트 안 `.ide/shadow.git`에 IDE 전용 "그림자 저장소"를 두고, 작업 폴더는 프로젝트 폴더를 그대로 쓴다.
//! 사용자의 실제 저장소(git, SVN, Perforce)는 건드리지 않는다.

use std::fmt;
use std::io;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use crate::project::Project;
use crate::text::Encoding;

/// 그림자 저장소. 복제해도 같은 저장소를 가리킨다.
#[derive(Debug, Clone)]
pub struct ReviewRepo {
    _private: (),
}

/// 검토 기준점: 그 시점 작업 폴더의 git tree.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Baseline {
    pub tree: String,
    pub created_at: SystemTime,
}

/// 기준점 이후 바뀐 파일들.
#[derive(Debug, Clone)]
pub struct ChangeSet {
    pub baseline: Baseline,
    pub current_tree: String,
    /// 경로 이름순.
    pub files: Vec<FileChange>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileChange {
    /// 프로젝트 기준 상대 경로 (바뀐 뒤 이름).
    pub path: PathBuf,
    /// 이름이 바뀌었으면 원래 이름.
    pub old_path: Option<PathBuf>,
    pub status: ChangeStatus,
    pub additions: u32,
    pub deletions: u32,
    pub binary: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChangeStatus {
    Added,
    Modified,
    Deleted,
    Renamed,
}

impl ChangeStatus {
    pub fn label(self) -> &'static str {
        match self {
            ChangeStatus::Added => "추가",
            ChangeStatus::Modified => "수정",
            ChangeStatus::Deleted => "삭제",
            ChangeStatus::Renamed => "이름 바뀜",
        }
    }
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct DiffOptions {
    /// 공백 차이 무시.
    pub ignore_whitespace: bool,
    /// CRLF/LF 차이 무시.
    pub ignore_line_endings: bool,
}

/// 파일 하나의 패치.
#[derive(Debug, Clone)]
pub struct FilePatch {
    /// unified diff (git 형식). 줄바꿈은 LF.
    pub patch: String,
    pub encoding: Encoding,
    /// true면 patch는 비어 있다.
    pub binary: bool,
}

#[derive(Debug)]
pub enum ReviewError {
    /// git 실행 파일을 찾지 못함.
    GitMissing,
    /// git 명령 실패 (git이 낸 메시지).
    Git(String),
    Io(io::Error),
}

impl fmt::Display for ReviewError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ReviewError::GitMissing => f.write_str(
                "git을 찾지 못함 (macOS: Xcode 명령줄 도구, Windows: Git for Windows 필요)",
            ),
            ReviewError::Git(msg) => write!(f, "git 오류: {msg}"),
            ReviewError::Io(e) => write!(f, "파일 오류: {e}"),
        }
    }
}

impl std::error::Error for ReviewError {}

impl From<io::Error> for ReviewError {
    fn from(e: io::Error) -> Self {
        ReviewError::Io(e)
    }
}

impl ReviewRepo {
    /// `.ide/shadow.git`을 열거나 만든다. 처음 만들 때는 지금 상태를 기준점으로 잡는다.
    pub fn open(project: &Project) -> Result<ReviewRepo, ReviewError> {
        let _ = project;
        todo!("2단계: Claude 구현 중 (stage2-engine)")
    }

    pub fn baseline(&self) -> Result<Baseline, ReviewError> {
        todo!("2단계: Claude 구현 중 (stage2-engine)")
    }

    /// "검토 완료": 지금 상태를 새 기준점으로.
    pub fn mark_reviewed(&self) -> Result<Baseline, ReviewError> {
        todo!("2단계: Claude 구현 중 (stage2-engine)")
    }

    /// 기준점 이후 바뀐 파일. 지금 상태를 찍어서 비교한다.
    pub fn changes(&self) -> Result<ChangeSet, ReviewError> {
        todo!("2단계: Claude 구현 중 (stage2-engine)")
    }

    /// 파일 하나의 패치. 파일 인코딩에 맞춰 글자로 바꿔 준다.
    pub fn file_patch(
        &self,
        changes: &ChangeSet,
        path: &Path,
        options: DiffOptions,
    ) -> Result<FilePatch, ReviewError> {
        let _ = (changes, path, options);
        todo!("2단계: Claude 구현 중 (stage2-engine)")
    }
}
