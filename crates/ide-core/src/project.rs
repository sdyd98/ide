//! 프로젝트 폴더, 무시 규칙, 파일 트리, 빠른 파일 열기 (docs/stage1-contract.md 2-2).
//!
//! 무시 규칙:
//! - 항상 무시: 빌드 산출물·도구 폴더 ([`ALWAYS_IGNORED`]). 경로 어디에 있든 이름이 같으면 뺀다.
//! - `.gitignore`, `.git/info/exclude` (git 저장소가 아니어도 `.gitignore`는 따른다).
//!
//! [`Project::list_dir`]와 [`Project::scan_files`]는 하위 폴더의 `.gitignore`까지 따른다.
//! [`Project::is_ignored`]는 파일 감시처럼 자주 불리는 곳에 쓰므로 프로젝트 맨 위의 `.gitignore`와
//! `.git/info/exclude`만 본다.

use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use ignore::gitignore::{Gitignore, GitignoreBuilder};
use nucleo_matcher::pattern::{CaseMatching, Normalization, Pattern};
use nucleo_matcher::{Config, Matcher, Utf32Str};

/// 이름이 같으면 항상 무시하는 폴더 (빌드 산출물, 도구 폴더).
/// Visual Studio 출력 폴더(`x64`, `Debug`, `Release` 등)와 CMake·Rust 빌드 폴더가 들어 있다.
pub const ALWAYS_IGNORED: &[&str] = &[
    ".git",
    ".ide",
    ".vs",
    ".worktrees",
    "x64",
    "x86",
    "Debug",
    "Release",
    "build",
    "out",
    "obj",
    "target",
    "node_modules",
];

/// 열린 프로젝트. 복제해도 같은 프로젝트를 가리킨다.
#[derive(Debug, Clone)]
pub struct Project {
    inner: Arc<Inner>,
}

#[derive(Debug)]
struct Inner {
    root: PathBuf,
    /// 맨 위 `.gitignore` + `.git/info/exclude`.
    root_ignore: Gitignore,
}

/// 트리 한 칸.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DirEntry {
    pub path: PathBuf,
    pub name: String,
    pub is_dir: bool,
}

/// 프로젝트 전체 파일 목록 (빠른 파일 열기용). 상대 경로, 이름순.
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
    /// 강조할 글자 위치 (상대 경로 문자열의 char 인덱스, 오름차순).
    pub indices: Vec<usize>,
}

fn is_always_ignored(name: &std::ffi::OsStr) -> bool {
    name.to_str().is_some_and(|n| ALWAYS_IGNORED.contains(&n))
}

/// `.gitignore`를 따르는 탐색기. `.gitignore` 같은 점 파일도 보여 준다.
pub(crate) fn walker(dir: &Path, max_depth: Option<usize>) -> ignore::WalkBuilder {
    let mut builder = ignore::WalkBuilder::new(dir);
    builder
        .max_depth(max_depth)
        .hidden(false)
        .require_git(false)
        .git_global(false)
        .filter_entry(|entry| !is_always_ignored(entry.file_name()));
    builder
}

/// Windows의 `canonicalize`가 붙이는 `\\?\` 접두어를 벗긴다.
/// `\\?\C:\a` → `C:\a`, `\\?\UNC\서버\공유` → `\\서버\공유`. git 같은 바깥 프로그램은 `\\?\` 경로를
/// 저장소로 알아보지 못한다. 긴 경로는 Rust 표준 라이브러리가 파일을 열 때 알아서 처리한다.
/// 다른 꼴(macOS 경로, 드라이브 문자가 없는 `\\?\` 경로)은 그대로 둔다.
pub(crate) fn strip_verbatim_prefix(path: PathBuf) -> PathBuf {
    let Some(s) = path.to_str() else {
        return path;
    };
    if let Some(rest) = s.strip_prefix(r"\\?\UNC\") {
        return PathBuf::from(format!(r"\\{rest}"));
    }
    if let Some(rest) = s.strip_prefix(r"\\?\") {
        let b = rest.as_bytes();
        if b.len() >= 3 && b[0].is_ascii_alphabetic() && b[1] == b':' && b[2] == b'\\' {
            return PathBuf::from(rest);
        }
    }
    path
}

impl Project {
    pub fn open(root: impl Into<PathBuf>) -> io::Result<Project> {
        let root = root.into();
        // macOS 경로는 `\\?\`로 시작할 수 없으니 OS 구분 없이 부른다.
        let root = strip_verbatim_prefix(std::fs::canonicalize(&root)?);
        if !root.is_dir() {
            return Err(io::Error::new(
                io::ErrorKind::NotADirectory,
                format!("{}는 폴더가 아님", root.display()),
            ));
        }
        let mut builder = GitignoreBuilder::new(&root);
        // 파일이 없으면 무시된다. 문법 오류가 있는 줄도 건너뛴다.
        let _ = builder.add(root.join(".gitignore"));
        let _ = builder.add(root.join(".git").join("info").join("exclude"));
        let root_ignore = builder.build().unwrap_or_else(|_| Gitignore::empty());
        Ok(Project {
            inner: Arc::new(Inner { root, root_ignore }),
        })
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
        if !dir.is_dir() {
            return Err(io::Error::new(
                io::ErrorKind::NotADirectory,
                format!("{}는 폴더가 아님", dir.display()),
            ));
        }
        let mut entries: Vec<DirEntry> = walker(dir, Some(1))
            .build()
            .filter_map(Result::ok)
            .filter(|e| e.depth() == 1)
            .map(|e| DirEntry {
                is_dir: e.file_type().is_some_and(|t| t.is_dir()),
                name: e.file_name().to_string_lossy().into_owned(),
                path: e.into_path(),
            })
            .collect();
        entries.sort_by(|a, b| {
            b.is_dir
                .cmp(&a.is_dir)
                .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
                .then_with(|| a.name.cmp(&b.name))
        });
        Ok(entries)
    }

    /// 무시할 경로인가. `path`는 절대 경로든 프로젝트 기준 상대 경로든 된다.
    pub fn is_ignored(&self, path: &Path, is_dir: bool) -> bool {
        let relative = path.strip_prefix(self.root()).unwrap_or(path);
        if relative
            .components()
            .any(|c| is_always_ignored(c.as_os_str()))
        {
            return true;
        }
        self.inner
            .root_ignore
            .matched_path_or_any_parents(relative, is_dir)
            .is_ignore()
    }

    /// 전체 파일 목록. 큰 프로젝트에서 오래 걸릴 수 있다.
    pub fn scan_files(&self) -> FileIndex {
        let root = self.root();
        let mut files: Vec<PathBuf> = walker(root, None)
            .build()
            .filter_map(Result::ok)
            .filter(|e| e.file_type().is_some_and(|t| t.is_file()))
            .filter_map(|e| e.path().strip_prefix(root).ok().map(Path::to_path_buf))
            .collect();
        files.sort();
        FileIndex { files }
    }
}

impl FileIndex {
    /// 상대 경로 목록으로 바로 만든다 (테스트, 나중에 증분 갱신용).
    pub fn from_paths(mut files: Vec<PathBuf>) -> Self {
        files.sort();
        FileIndex { files }
    }

    pub fn len(&self) -> usize {
        self.files.len()
    }

    pub fn is_empty(&self) -> bool {
        self.files.is_empty()
    }

    pub fn paths(&self) -> &[PathBuf] {
        &self.files
    }

    /// 퍼지 검색. 점수 높은 순, 같으면 짧은 경로, 그다음 이름순. 빈 검색어면 앞에서부터 `limit`개.
    pub fn search(&self, query: &str, limit: usize) -> Vec<FileMatch> {
        let query = query.trim();
        if query.is_empty() {
            return self
                .files
                .iter()
                .take(limit)
                .map(|p| FileMatch {
                    path: p.clone(),
                    score: 0,
                    indices: Vec::new(),
                })
                .collect();
        }
        let pattern = Pattern::parse(query, CaseMatching::Smart, Normalization::Smart);
        let mut matcher = Matcher::new(Config::DEFAULT.match_paths());
        let mut buf = Vec::new();
        let mut indices = Vec::new();
        let mut found: Vec<FileMatch> = Vec::new();
        for path in &self.files {
            let text = path.to_string_lossy();
            indices.clear();
            let haystack = Utf32Str::new(&text, &mut buf);
            if let Some(score) = pattern.indices(haystack, &mut matcher, &mut indices) {
                indices.sort_unstable();
                indices.dedup();
                found.push(FileMatch {
                    path: path.clone(),
                    score,
                    indices: indices.iter().map(|&i| i as usize).collect(),
                });
            }
        }
        found.sort_by(|a, b| {
            b.score
                .cmp(&a.score)
                .then_with(|| a.path.as_os_str().len().cmp(&b.path.as_os_str().len()))
                .then_with(|| a.path.cmp(&b.path))
        });
        found.truncate(limit);
        found
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 임시 폴더에 작은 프로젝트를 만든다.
    fn sample() -> (tempfile::TempDir, Project) {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        for p in [
            "src/net/Session.cpp",
            "src/net/Session.h",
            "src/game/Player.cpp",
            "src/game/player_util.h",
            "src/generated/Big.generated.cpp",
            "x64/Debug/GameServer.obj",
            "build/CMakeCache.txt",
            ".vs/GameServer/v17/.suo",
            "logs/server.log",
            "GameServer.sln",
            "CMakeLists.txt",
            ".gitignore",
        ] {
            let path = root.join(p);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(&path, "x").unwrap();
        }
        std::fs::write(root.join(".gitignore"), "logs/\n*.log\n").unwrap();
        let project = Project::open(root).unwrap();
        (dir, project)
    }

    fn rel(project: &Project, path: &Path) -> String {
        path.strip_prefix(project.root())
            .unwrap()
            .to_string_lossy()
            .replace('\\', "/")
    }

    #[test]
    fn strips_windows_verbatim_prefix() {
        let strip = |s: &str| strip_verbatim_prefix(PathBuf::from(s));
        assert_eq!(
            strip(r"\\?\C:\Users\a\proj"),
            PathBuf::from(r"C:\Users\a\proj")
        );
        assert_eq!(strip(r"\\?\d:\"), PathBuf::from(r"d:\"));
        assert_eq!(
            strip(r"\\?\UNC\server\share\proj"),
            PathBuf::from(r"\\server\share\proj")
        );
        // 드라이브 문자가 없는 장치 경로, 이미 보통 꼴인 경로, macOS 경로는 그대로.
        assert_eq!(
            strip(r"\\?\Volume{1234}\proj"),
            PathBuf::from(r"\\?\Volume{1234}\proj")
        );
        assert_eq!(strip(r"C:\proj"), PathBuf::from(r"C:\proj"));
        assert_eq!(strip("/Users/a/proj"), PathBuf::from("/Users/a/proj"));
    }

    #[test]
    fn opened_root_has_no_verbatim_prefix() {
        let (_dir, project) = sample();
        assert!(!project.root().to_string_lossy().starts_with(r"\\?\"));
        assert!(project.root().is_absolute());
    }

    #[test]
    fn list_dir_sorts_dirs_first_and_skips_ignored() {
        let (_dir, project) = sample();
        let names: Vec<String> = project
            .list_dir(project.root())
            .unwrap()
            .into_iter()
            .map(|e| e.name)
            .collect();
        // x64, build, .vs(항상 무시), logs(.gitignore)는 빠진다. 폴더 먼저, 대소문자 무시 이름순.
        assert_eq!(
            names,
            ["src", ".gitignore", "CMakeLists.txt", "GameServer.sln"]
        );
    }

    #[test]
    fn list_dir_one_level() {
        let (_dir, project) = sample();
        let entries = project.list_dir(&project.root().join("src")).unwrap();
        let names: Vec<(&str, bool)> = entries
            .iter()
            .map(|e| (e.name.as_str(), e.is_dir))
            .collect();
        assert_eq!(names, [("game", true), ("generated", true), ("net", true)]);
        assert_eq!(rel(&project, &entries[2].path), "src/net");
    }

    #[test]
    fn is_ignored_rules() {
        let (_dir, project) = sample();
        let root = project.root();
        assert!(project.is_ignored(&root.join("x64/Debug/GameServer.obj"), false));
        assert!(project.is_ignored(Path::new("build/CMakeCache.txt"), false));
        assert!(project.is_ignored(&root.join("logs"), true));
        assert!(project.is_ignored(&root.join("src/a.log"), false));
        assert!(!project.is_ignored(&root.join("src/net/Session.cpp"), false));
        assert!(!project.is_ignored(Path::new("CMakeLists.txt"), false));
    }

    #[test]
    fn scan_files_lists_only_visible_files() {
        let (_dir, project) = sample();
        let index = project.scan_files();
        let files: Vec<String> = index
            .paths()
            .iter()
            .map(|p| p.to_string_lossy().replace('\\', "/"))
            .collect();
        assert_eq!(
            files,
            [
                ".gitignore",
                "CMakeLists.txt",
                "GameServer.sln",
                "src/game/Player.cpp",
                "src/game/player_util.h",
                "src/generated/Big.generated.cpp",
                "src/net/Session.cpp",
                "src/net/Session.h",
            ]
        );
    }

    #[test]
    fn search_finds_and_ranks() {
        let (_dir, project) = sample();
        let index = project.scan_files();
        let hits = index.search("sess", 10);
        let paths: Vec<String> = hits
            .iter()
            .map(|h| h.path.to_string_lossy().replace('\\', "/"))
            .collect();
        assert_eq!(paths, ["src/net/Session.h", "src/net/Session.cpp"]);
        // 강조 위치는 실제 글자를 가리킨다.
        let text: Vec<char> = hits[0].path.to_string_lossy().chars().collect();
        let picked: String = hits[0].indices.iter().map(|&i| text[i]).collect();
        assert_eq!(picked.to_lowercase(), "sess");
        // 'h'가 없는 Session.cpp는 "sesh"에 걸리지 않는다.
        let only_h = index.search("sesh", 10);
        assert_eq!(only_h.len(), 1);
        assert!(only_h[0].path.ends_with("Session.h"));
    }

    #[test]
    fn search_is_case_smart() {
        let index = FileIndex::from_paths(vec![
            "src/game/Player.cpp".into(),
            "src/game/player_util.h".into(),
        ]);
        // 소문자 검색어는 대소문자 무시.
        assert_eq!(index.search("player", 10).len(), 2);
        // 대문자가 섞이면 대소문자를 지킨다.
        let hits = index.search("Player", 10);
        assert_eq!(hits.len(), 1);
        assert!(hits[0].path.ends_with("Player.cpp"));
    }

    #[test]
    fn empty_query_returns_first_files() {
        let index = FileIndex::from_paths(vec!["b.h".into(), "a.cpp".into(), "c.cpp".into()]);
        let hits = index.search("  ", 2);
        assert_eq!(hits.len(), 2);
        assert_eq!(hits[0].path, PathBuf::from("a.cpp"));
        assert!(hits[0].indices.is_empty());
    }

    #[test]
    fn sample_game_server_project() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../samples/game-server");
        let project = Project::open(&root).unwrap();
        assert_eq!(project.name(), "game-server");
        let index = project.scan_files();
        assert!(
            index
                .paths()
                .iter()
                .any(|p| p.ends_with("PacketHandler.cpp"))
        );
        let top = index.search("pkthandlercpp", 1);
        assert!(top[0].path.ends_with("PacketHandler.cpp"));
    }
}
