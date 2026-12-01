//! 빌드 파일 짝 검사 (docs/stage2-contract.md 3-2, plan 3-6).
//!
//! 기준점 이후 추가·삭제·이름 바뀐 C++ 파일이 Windows(.vcxproj, .vcxproj.filters)와
//! Linux(CMakeLists.txt) 빌드 파일 양쪽에 반영됐는지 본다.
//!
//! - 어느 빌드 파일을 볼지: 그 C++ 파일에서 위로 올라가며 처음 만나는 `.vcxproj`가 있는 폴더(그 폴더의
//!   모든 `.vcxproj`와 짝 `.filters`)와, 처음 만나는 `CMakeLists.txt`.
//! - `file(GLOB ...)`을 쓰는 `CMakeLists.txt`는 그 폴더 아래를 전부 포함하는 것으로 본다.
//! - `.vcxproj` 경로는 Windows처럼 대소문자를 무시하고, `CMakeLists.txt` 경로는 Linux처럼 대소문자를 지킨다.
//! - 한쪽 플랫폼 전용 파일 예외: `.ide/build-pairs-ignore.txt` (gitignore 문법, 예: `**/Iocp*.cpp`).

use std::path::{Component, Path, PathBuf};

use ignore::gitignore::{Gitignore, GitignoreBuilder};

use crate::project::Project;
use crate::review::{ChangeSet, ChangeStatus};
use crate::text;

/// 예외 목록 파일 (프로젝트 기준).
pub const IGNORE_FILE: &str = ".ide/build-pairs-ignore.txt";

const CPP_EXTENSIONS: &[&str] = &["cpp", "cc", "cxx", "c", "h", "hpp", "hxx", "inl", "ipp"];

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

fn is_cpp(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| CPP_EXTENSIONS.contains(&e.to_ascii_lowercase().as_str()))
}

/// `a/./b/../c` → `a/c`. 프로젝트 밖으로 나가는 `..`는 그대로 남는다.
fn normalize(path: &Path) -> PathBuf {
    let mut out: Vec<Component> = Vec::new();
    for c in path.components() {
        match c {
            Component::CurDir => {}
            Component::ParentDir => {
                if matches!(out.last(), Some(Component::Normal(_))) {
                    out.pop();
                } else {
                    out.push(c);
                }
            }
            other => out.push(other),
        }
    }
    out.iter().collect()
}

/// 빌드 파일에 적힌 경로(`\` 또는 `/`)를 프로젝트 기준 상대 경로로.
fn resolve(build_dir: &Path, entry: &str) -> PathBuf {
    let entry = entry.trim().replace('\\', "/");
    let relative: PathBuf = entry.split('/').filter(|s| !s.is_empty()).collect();
    normalize(&build_dir.join(relative))
}

fn same_path_ignore_case(a: &Path, b: &Path) -> bool {
    a.to_string_lossy().to_lowercase() == b.to_string_lossy().to_lowercase()
}

/// `.vcxproj` / `.vcxproj.filters`에서 항목 경로(`Include="..."`)를 뽑는다.
fn vcxproj_items(text: &str) -> Vec<String> {
    const ITEMS: &[&str] = &["ClCompile", "ClInclude", "None", "Text", "CustomBuild"];
    let mut found = Vec::new();
    let mut rest = text;
    while let Some(start) = rest.find('<') {
        rest = &rest[start + 1..];
        let end = rest.find('>').unwrap_or(rest.len());
        let tag = &rest[..end];
        let name = tag.split(|c: char| c.is_whitespace()).next().unwrap_or("");
        if ITEMS.contains(&name)
            && let Some(i) = tag.find("Include=\"")
        {
            let value = &tag[i + "Include=\"".len()..];
            if let Some(close) = value.find('"') {
                found.push(value[..close].to_string());
            }
        }
        rest = &rest[end..];
    }
    found
}

/// `CMakeLists.txt`에서 C++ 파일 경로처럼 보이는 낱말을 뽑는다. GLOB을 쓰면 `None`.
fn cmake_items(text: &str) -> Option<Vec<String>> {
    let mut items = Vec::new();
    for line in text.lines() {
        let line = line.split('#').next().unwrap_or("");
        if line.contains("GLOB") {
            return None;
        }
        for word in line.split(|c: char| c.is_whitespace() || matches!(c, '(' | ')' | '"')) {
            let word = word
                .trim_start_matches("${CMAKE_CURRENT_SOURCE_DIR}/")
                .trim_start_matches("${CMAKE_CURRENT_LIST_DIR}/")
                .trim_start_matches("${PROJECT_SOURCE_DIR}/");
            if !word.is_empty() && is_cpp(Path::new(word)) {
                items.push(word.to_string());
            }
        }
    }
    Some(items)
}

/// 한 빌드 파일과, 그 파일이 가리키는 C++ 파일 목록.
struct BuildFile {
    /// 프로젝트 기준 상대 경로.
    path: PathBuf,
    /// `None`이면 GLOB: 그 폴더 아래 전부 포함.
    entries: Option<Vec<PathBuf>>,
    ignore_case: bool,
}

impl BuildFile {
    fn load(root: &Path, rel: &Path) -> Option<BuildFile> {
        let content = text::load(&root.join(rel)).ok()?.text;
        let dir = rel.parent().unwrap_or(Path::new(""));
        let is_cmake = rel
            .file_name()
            .is_some_and(|n| n.eq_ignore_ascii_case("CMakeLists.txt"));
        let entries = if is_cmake {
            cmake_items(&content).map(|items| items.iter().map(|e| resolve(dir, e)).collect())
        } else {
            Some(
                vcxproj_items(&content)
                    .iter()
                    .map(|e| resolve(dir, e))
                    .collect(),
            )
        };
        Some(BuildFile {
            path: rel.to_path_buf(),
            entries,
            ignore_case: !is_cmake,
        })
    }

    fn lists(&self, source: &Path) -> bool {
        match &self.entries {
            None => {
                let dir = self.path.parent().unwrap_or(Path::new(""));
                source.starts_with(dir)
            }
            Some(entries) => entries.iter().any(|e| {
                if self.ignore_case {
                    same_path_ignore_case(e, source)
                } else {
                    e == source
                }
            }),
        }
    }
}

/// `source`에서 위로 올라가며 가장 가까운 빌드 파일들을 찾는다. (Windows 쪽, Linux 쪽)
fn nearest_build_files(root: &Path, source: &Path) -> (Vec<PathBuf>, Option<PathBuf>) {
    let mut vcxprojs: Vec<PathBuf> = Vec::new();
    let mut cmake: Option<PathBuf> = None;
    let mut dir = source.parent();
    while let Some(d) = dir {
        if let Ok(read) = std::fs::read_dir(root.join(d)) {
            let mut here_vcx = Vec::new();
            let mut here_cmake = None;
            for entry in read.flatten() {
                let name = entry.file_name();
                let name = name.to_string_lossy();
                if name.to_ascii_lowercase().ends_with(".vcxproj") {
                    here_vcx.push(d.join(&*name));
                } else if name == "CMakeLists.txt" {
                    here_cmake = Some(d.join(&*name));
                }
            }
            if vcxprojs.is_empty() && !here_vcx.is_empty() {
                here_vcx.sort();
                vcxprojs = here_vcx;
            }
            if cmake.is_none() {
                cmake = here_cmake;
            }
        }
        if !vcxprojs.is_empty() && cmake.is_some() {
            break;
        }
        dir = d.parent();
    }
    (vcxprojs, cmake)
}

/// 기준점 이후 바뀐 C++ 파일의 빌드 파일 짝을 검사한다.
pub fn check(project: &Project, changes: &ChangeSet) -> Vec<BuildFileIssue> {
    let root = project.root();
    let ignore = load_ignore(root);
    let mut issues = Vec::new();
    for change in &changes.files {
        let mut targets: Vec<(&Path, IssueKind)> = Vec::new();
        match change.status {
            ChangeStatus::Added => targets.push((&change.path, IssueKind::Missing)),
            ChangeStatus::Deleted => targets.push((&change.path, IssueKind::StillListed)),
            ChangeStatus::Renamed => {
                targets.push((&change.path, IssueKind::Missing));
                if let Some(old) = &change.old_path {
                    targets.push((old, IssueKind::StillListed));
                }
            }
            ChangeStatus::Modified => {}
        }
        for (source, kind) in targets {
            if !is_cpp(source) || ignore.matched(source, false).is_ignore() {
                continue;
            }
            issues.extend(check_one(root, source, kind));
        }
    }
    issues
}

fn check_one(root: &Path, source: &Path, kind: IssueKind) -> Vec<BuildFileIssue> {
    let (vcxprojs, cmake) = nearest_build_files(root, source);
    let mut build_files: Vec<BuildFile> = Vec::new();
    for vcx in &vcxprojs {
        if let Some(bf) = BuildFile::load(root, vcx) {
            build_files.push(bf);
        }
        let mut filters = vcx.clone().into_os_string();
        filters.push(".filters");
        let filters = PathBuf::from(filters);
        if root.join(&filters).exists()
            && let Some(bf) = BuildFile::load(root, &filters)
        {
            build_files.push(bf);
        }
    }
    if let Some(c) = &cmake
        && let Some(bf) = BuildFile::load(root, c)
    {
        build_files.push(bf);
    }

    let mut issues = Vec::new();
    // 같은 폴더에 .vcxproj가 여러 개면 그중 하나에만 있어도 된다 (filters도 마찬가지).
    let vcx: Vec<&BuildFile> = build_files.iter().filter(|b| is_vcxproj(&b.path)).collect();
    let filters: Vec<&BuildFile> = build_files.iter().filter(|b| is_filters(&b.path)).collect();
    let cmakes: Vec<&BuildFile> = build_files
        .iter()
        .filter(|b| !is_vcxproj(&b.path) && !is_filters(&b.path))
        .collect();
    for group in [vcx, filters, cmakes] {
        if group.is_empty() {
            continue;
        }
        let listed: Vec<&&BuildFile> = group.iter().filter(|b| b.lists(source)).collect();
        match kind {
            IssueKind::Missing if listed.is_empty() => issues.push(BuildFileIssue {
                source: source.to_path_buf(),
                build_file: group[0].path.clone(),
                kind,
            }),
            IssueKind::StillListed => {
                for b in listed {
                    issues.push(BuildFileIssue {
                        source: source.to_path_buf(),
                        build_file: b.path.clone(),
                        kind,
                    });
                }
            }
            _ => {}
        }
    }
    issues
}

fn is_vcxproj(p: &Path) -> bool {
    p.extension()
        .is_some_and(|e| e.eq_ignore_ascii_case("vcxproj"))
}

fn is_filters(p: &Path) -> bool {
    p.extension()
        .is_some_and(|e| e.eq_ignore_ascii_case("filters"))
}

fn load_ignore(root: &Path) -> Gitignore {
    let mut builder = GitignoreBuilder::new(root);
    let _ = builder.add(root.join(IGNORE_FILE));
    builder.build().unwrap_or_else(|_| Gitignore::empty())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::review::ReviewRepo;
    use crate::review::tests::copy_sample;

    fn messages(issues: &[BuildFileIssue]) -> Vec<String> {
        let mut v: Vec<String> = issues
            .iter()
            .map(|i| {
                format!(
                    "{} | {}",
                    i.source.to_string_lossy().replace('\\', "/"),
                    i.message()
                )
            })
            .collect();
        v.sort();
        v
    }

    fn setup() -> (tempfile::TempDir, Project, ReviewRepo) {
        let dir = copy_sample();
        let project = Project::open(dir.path()).unwrap();
        let repo = ReviewRepo::open(&project).unwrap();
        (dir, project, repo)
    }

    #[test]
    fn new_file_missing_everywhere() {
        let (_dir, project, repo) = setup();
        std::fs::write(project.root().join("src/game/Guild.cpp"), "int g;\n").unwrap();
        let issues = check(&project, &repo.changes().unwrap());
        assert_eq!(
            messages(&issues),
            [
                "src/game/Guild.cpp | CMakeLists.txt에 없음",
                "src/game/Guild.cpp | GameServer.vcxproj.filters에 없음",
                "src/game/Guild.cpp | GameServer.vcxproj에 없음",
            ]
        );
    }

    #[test]
    fn new_file_added_only_to_cmake() {
        let (_dir, project, repo) = setup();
        let root = project.root();
        std::fs::write(root.join("src/game/Guild.cpp"), "int g;\n").unwrap();
        let cmake = root.join("CMakeLists.txt");
        let text = std::fs::read_to_string(&cmake).unwrap();
        std::fs::write(
            &cmake,
            text.replace(
                "    src/game/Player.cpp\n",
                "    src/game/Player.cpp\n    src/game/Guild.cpp\n",
            ),
        )
        .unwrap();
        let issues = check(&project, &repo.changes().unwrap());
        assert_eq!(
            messages(&issues),
            [
                "src/game/Guild.cpp | GameServer.vcxproj.filters에 없음",
                "src/game/Guild.cpp | GameServer.vcxproj에 없음",
            ]
        );
    }

    #[test]
    fn new_file_in_vcxproj_with_different_case_is_fine() {
        let (_dir, project, repo) = setup();
        let root = project.root();
        std::fs::write(root.join("src/game/Guild.cpp"), "int g;\n").unwrap();
        for name in ["GameServer.vcxproj", "GameServer.vcxproj.filters"] {
            let path = root.join(name);
            let d = text::load(&path).unwrap();
            let edited = d.text.replacen(
                "<ClCompile Include=\"src\\game\\Player.cpp\"",
                "<ClCompile Include=\"SRC\\Game\\guild.cpp\" />\n    <ClCompile Include=\"src\\game\\Player.cpp\"",
                1,
            );
            text::save(&path, &edited, &d.format).unwrap();
        }
        let cmake = root.join("CMakeLists.txt");
        let text = std::fs::read_to_string(&cmake).unwrap();
        std::fs::write(
            &cmake,
            text.replace(
                "add_executable(GameServer\n",
                "add_executable(GameServer\n    ${CMAKE_CURRENT_SOURCE_DIR}/src/game/Guild.cpp\n",
            ),
        )
        .unwrap();
        let issues = check(&project, &repo.changes().unwrap());
        assert!(issues.is_empty(), "{:?}", messages(&issues));
    }

    #[test]
    fn deleted_file_still_listed() {
        let (_dir, project, repo) = setup();
        std::fs::remove_file(project.root().join("src/game/Player.cpp")).unwrap();
        let issues = check(&project, &repo.changes().unwrap());
        assert_eq!(
            messages(&issues),
            [
                "src/game/Player.cpp | 지웠는데 CMakeLists.txt에 아직 있음",
                "src/game/Player.cpp | 지웠는데 GameServer.vcxproj.filters에 아직 있음",
                "src/game/Player.cpp | 지웠는데 GameServer.vcxproj에 아직 있음",
            ]
        );
    }

    #[test]
    fn modified_and_non_cpp_files_are_not_checked() {
        let (_dir, project, repo) = setup();
        let root = project.root();
        std::fs::write(root.join("notes.txt"), "메모\n").unwrap();
        let player = root.join("src/game/Player.cpp");
        let t = std::fs::read_to_string(&player).unwrap();
        std::fs::write(&player, t + "// 고침\n").unwrap();
        assert!(check(&project, &repo.changes().unwrap()).is_empty());
    }

    #[test]
    fn glob_cmake_covers_folder_and_ignore_list_works() {
        let (_dir, project, repo) = setup();
        let root = project.root();
        std::fs::write(
            root.join("CMakeLists.txt"),
            "cmake_minimum_required(VERSION 3.20)\nproject(GameServer CXX)\nfile(GLOB_RECURSE SRC src/*.cpp)\nadd_executable(GameServer ${SRC})\n",
        )
        .unwrap();
        std::fs::write(root.join("src/net/IocpPoller.cpp"), "// Windows 전용\n").unwrap();
        std::fs::write(root.join("src/net/EpollPoller.cpp"), "// Linux 전용\n").unwrap();
        std::fs::create_dir_all(root.join(".ide")).unwrap();
        std::fs::write(root.join(IGNORE_FILE), "**/EpollPoller.cpp\n").unwrap();
        let issues = check(&project, &repo.changes().unwrap());
        // GLOB이라 CMake 쪽은 문제 없음, EpollPoller는 예외, IocpPoller만 vcxproj 쪽 문제.
        assert_eq!(
            messages(&issues),
            [
                "src/net/IocpPoller.cpp | GameServer.vcxproj.filters에 없음",
                "src/net/IocpPoller.cpp | GameServer.vcxproj에 없음",
            ]
        );
    }

    #[test]
    fn parses_vcxproj_items() {
        let xml = r#"<ItemGroup>
    <ClCompile Include="src\main.cpp" />
    <ClInclude Include="src\a.h">
      <Filter>Header Files</Filter>
    </ClInclude>
    <Filter Include="Source Files" />
  </ItemGroup>"#;
        assert_eq!(vcxproj_items(xml), ["src\\main.cpp", "src\\a.h"]);
    }

    #[test]
    fn normalizes_relative_entries() {
        assert_eq!(
            resolve(Path::new("server/build"), "..\\src\\.\\a.cpp"),
            PathBuf::from("server").join("src").join("a.cpp")
        );
    }
}
