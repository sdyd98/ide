//! 솔루션(`.sln`)·프로젝트(`.vcxproj`)·필터(`.vcxproj.filters`) 읽기와 git 브랜치 읽기.
//!
//! 약속은 `docs/rider-ui-contract.md` 4장. 모든 함수는 블로킹 I/O라 화면은 백그라운드에서 부른다.

use std::io;
use std::path::{Path, PathBuf};

/// 프로젝트 폴더에서 찾은 솔루션 (`.sln`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Solution {
    /// 프로젝트 루트 기준 `.sln` 경로.
    pub path: PathBuf,
    /// 파일 이름에서 확장자를 뺀 것.
    pub name: String,
    pub projects: Vec<SolutionProject>,
    /// "Debug|x64" 같은 빌드 구성 (`SolutionConfigurationPlatforms` 순서).
    pub configurations: Vec<String>,
}

/// 솔루션 안의 프로젝트 하나.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SolutionProject {
    pub name: String,
    /// 프로젝트 루트 기준 `.vcxproj` 경로.
    pub path: PathBuf,
    /// 솔루션 폴더 안에 있으면 그 경로 (`NestedProjects`). 바깥 폴더가 먼저.
    pub solution_folder: Vec<String>,
    /// `ClCompile`, `ClInclude`, `None`, `Text` 등 파일 항목.
    pub items: Vec<ProjectItem>,
    /// `.vcxproj`를 못 읽으면 false (트리에 "(읽지 못함)").
    pub loaded: bool,
}

/// 프로젝트에 들어 있는 파일 하나.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProjectItem {
    /// 프로젝트 루트 기준 파일 경로 (`\`는 `/`로 바꿈).
    pub path: PathBuf,
    /// `.filters`의 필터 경로 (예: `Source Files\net`). 없으면 프로젝트 바로 아래.
    pub filter: Option<String>,
    pub kind: ItemKind,
}

/// 파일 종류 (아이콘용).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ItemKind {
    /// `ClCompile` 또는 소스 확장자.
    Source,
    /// `ClInclude` 또는 헤더 확장자.
    Header,
    Other,
}

/// 화면에 그릴 솔루션 트리의 한 칸.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SolutionNode {
    /// 솔루션 폴더 또는 필터.
    Folder {
        name: String,
        children: Vec<SolutionNode>,
    },
    Project {
        name: String,
        path: PathBuf,
        loaded: bool,
        children: Vec<SolutionNode>,
    },
    File {
        name: String,
        path: PathBuf,
        kind: ItemKind,
    },
}

/// 루트 바로 아래의 `.sln`을 이름순으로 찾는다. 없으면 빈 목록.
pub fn find_solutions(root: &Path) -> Vec<PathBuf> {
    let _ = root;
    todo!("rider-ui-engine")
}

/// `.sln`과 그 안의 `.vcxproj`·`.filters`를 읽는다.
pub fn load(root: &Path, sln: &Path) -> io::Result<Solution> {
    let _ = (root, sln);
    todo!("rider-ui-engine")
}

impl Solution {
    /// 화면에 그릴 트리: 솔루션 폴더 → 프로젝트 → 필터 → 파일. 각 단계는 폴더 먼저, 이름순.
    pub fn tree(&self) -> Vec<SolutionNode> {
        todo!("rider-ui-engine")
    }

    /// 파일이 속한 프로젝트와 필터 경로 (상태바 위치 경로, 열린 파일 따라가기용).
    pub fn locate(&self, path: &Path) -> Option<(&SolutionProject, Option<&str>)> {
        let _ = path;
        todo!("rider-ui-engine")
    }
}

/// git 브랜치 이름. 루트에서 위로 올라가며 `.git`(폴더 또는 worktree 파일)을 찾아 `HEAD`를 읽는다.
/// 분리된 HEAD면 짧은 커밋 해시. git 명령을 부르지 않는다.
pub fn current_branch(root: &Path) -> Option<String> {
    let _ = root;
    todo!("rider-ui-engine")
}
