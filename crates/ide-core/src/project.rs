use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use ignore::gitignore::{Gitignore, GitignoreBuilder};
use nucleo_matcher::pattern::{CaseMatching, Normalization, Pattern};
use nucleo_matcher::{Config, Matcher, Utf32Str};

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

#[derive(Debug, Clone)]
pub struct Project {
    inner: Arc<Inner>,
}

#[derive(Debug)]
struct Inner {
    root: PathBuf,
    root_ignore: Gitignore,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DirEntry {
    pub path: PathBuf,
    pub name: String,
    pub is_dir: bool,
}

#[derive(Debug, Clone, Default)]
pub struct FileIndex {
    files: Vec<PathBuf>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileMatch {
    pub path: PathBuf,
    pub score: u32,
    pub indices: Vec<usize>,
}

fn is_always_ignored(name: &std::ffi::OsStr) -> bool {
    name.to_str().is_some_and(|n| ALWAYS_IGNORED.contains(&n))
}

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
        let root = strip_verbatim_prefix(std::fs::canonicalize(&root)?);
        if !root.is_dir() {
            return Err(io::Error::new(
                io::ErrorKind::NotADirectory,
                format!("{}는 폴더가 아님", root.display()),
            ));
        }
        let mut builder = GitignoreBuilder::new(&root);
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

    pub fn name(&self) -> String {
        self.root()
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| self.root().display().to_string())
    }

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
        let text: Vec<char> = hits[0].path.to_string_lossy().chars().collect();
        let picked: String = hits[0].indices.iter().map(|&i| text[i]).collect();
        assert_eq!(picked.to_lowercase(), "sess");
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
        assert_eq!(index.search("player", 10).len(), 2);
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
