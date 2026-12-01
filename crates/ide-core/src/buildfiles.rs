//! 빌드 파일 짝 검사 (docs/stage2-contract.md 3-2, plan 3-6).
//!
//! 기준점 이후 추가·삭제·이름 바뀐 C++ 파일이 Windows(.vcxproj, .vcxproj.filters)와
//! Linux(CMakeLists.txt) 빌드 파일 양쪽에 반영됐는지 본다.

use std::path::PathBuf;

use crate::project::Project;
use crate::review::ChangeSet;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BuildFileIssue {
    /// 문제의 C++ 파일 (상대 경로).
    pub source: PathBuf,
    /// 어느 빌드 파일 (상대 경로).
    pub build_file: PathBuf,
    pub kind: IssueKind,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IssueKind {
    /// 새 파일인데 이 빌드 파일에 없음.
    Missing,
    /// 지운 파일인데 이 빌드 파일에 아직 있음.
    StillListed,
}

impl BuildFileIssue {
    /// 예: "GameServer.vcxproj에 없음".
    pub fn message(&self) -> String {
        let name = self
            .build_file
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        match self.kind {
            IssueKind::Missing => format!("{name}에 없음"),
            IssueKind::StillListed => format!("지웠는데 {name}에 아직 있음"),
        }
    }
}

pub fn check(project: &Project, changes: &ChangeSet) -> Vec<BuildFileIssue> {
    let _ = (project, changes);
    todo!("2단계: Claude 구현 중 (stage2-engine)")
}
