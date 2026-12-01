//! 프로젝트 폴더, 무시 규칙, 파일 트리, 빠른 파일 열기 (docs/stage1-contract.md 2-2).

use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// 열린 프로젝트. 복제해도 같은 프로젝트를 가리킨다.
#[derive(Debug, Clone)]
pub struct Project {
    inner: Arc<Inner>,
}

#[derive(Debug)]
struct Inner {
    root: PathBuf,
}

/// 트리 한 칸.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DirEntry {
    pub path: PathBuf,
    pub name: String,
    pub is_dir: bool,
}

/// 프로젝트 전체 파일 목록 (빠른 파일 열기용).
#[derive(Debug, Clone, Default)]
pub struct FileIndex {
    files: Vec<PathBuf>,
}

/// 빠른 파일 열기 검색 결과 하나.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileMatch {
    /// 프로젝트 기준 상대 경로.
    pub path: PathBuf,
    pub score: u32,
    /// 강조할 글자 위치 (상대 경로 문자열의 char 인덱스).
    pub indices: Vec<usize>,
}

impl Project {
    pub fn open(root: impl Into<PathBuf>) -> io::Result<Project> {
        let root = root.into();
        let _ = &root;
        todo!("1단계: Claude 구현 중 (stage1-engine)")
    }

    pub fn root(&self) -> &Path {
        &self.inner.root
    }

    /// 폴더 이름.
    pub fn name(&self) -> String {
        self.root()
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| self.root().display().to_string())
    }

    /// 한 단계만. 폴더 먼저, 이름순(대소문자 무시). 무시 규칙 적용.
    pub fn list_dir(&self, dir: &Path) -> io::Result<Vec<DirEntry>> {
        let _ = dir;
        todo!("1단계: Claude 구현 중 (stage1-engine)")
    }

    pub fn is_ignored(&self, path: &Path, is_dir: bool) -> bool {
        let _ = (path, is_dir);
        todo!("1단계: Claude 구현 중 (stage1-engine)")
    }

    /// 전체 파일 목록. 큰 프로젝트에서 오래 걸릴 수 있다.
    pub fn scan_files(&self) -> FileIndex {
        todo!("1단계: Claude 구현 중 (stage1-engine)")
    }
}

impl FileIndex {
    pub fn len(&self) -> usize {
        self.files.len()
    }

    pub fn is_empty(&self) -> bool {
        self.files.is_empty()
    }

    /// 퍼지 검색. 점수 높은 순. 빈 검색어면 앞에서부터 `limit`개.
    pub fn search(&self, query: &str, limit: usize) -> Vec<FileMatch> {
        let _ = (query, limit);
        todo!("1단계: Claude 구현 중 (stage1-engine)")
    }
}
