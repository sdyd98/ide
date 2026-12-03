//! 검토 기준점과 바뀐 파일 목록 (docs/stage2-contract.md 3-1).
//!
//! 프로젝트 안 `.ide/shadow.git`에 IDE 전용 "그림자 저장소"를 두고, 작업 폴더는 프로젝트 폴더를 그대로 쓴다
//! (`git --git-dir=.ide/shadow.git --work-tree=<프로젝트>`). 사용자의 실제 저장소(git, SVN, Perforce)는
//! 건드리지 않는다. 그림자 저장소의 인덱스는 계속 남아 있어서 두 번째 찍기부터는 바뀐 파일만 다시 읽는다.
//!
//! - 기준점: `refs/ide/baseline` (그 시점 작업 폴더의 tree). 지난 기준점은 `refs/ide/reviewed/<초>`에 20개까지.
//! - 무시: 프로젝트 `.gitignore`(git이 읽음) + [`ALWAYS_IGNORED`] + 5MB 넘는 파일 (그림자 저장소 `info/exclude`).
//! - 쓰기 잠금: 그림자 저장소에 쓰는 git 명령은 `ide-write-guard` 파일의 OS 파일 잠금을 잡고 돌린다. 이 잠금은
//!   IDE가 갑자기 꺼지면 OS가 풀어 주므로, 잠금을 잡은 뒤에도 남아 있는 git 잠금 파일(`index.lock` 등)은
//!   꺼진 IDE가 남긴 것으로 보고 지운다. 남은 `index.lock` 하나 때문에 기준점 준비가 계속 실패하던 문제를 막는다.

use std::collections::BTreeMap;
use std::fmt;
use std::io;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use crate::project::{ALWAYS_IGNORED, Project};
use crate::text::{self, Encoding};

/// 이보다 큰 파일은 기준점에 넣지 않는다.
pub const MAX_FILE_BYTES: u64 = 5 * 1024 * 1024;
/// 지난 기준점을 몇 개까지 남길지.
const KEEP_REVIEWED: usize = 20;
const BASELINE_REF: &str = "refs/ide/baseline";
const REVIEWED_PREFIX: &str = "refs/ide/reviewed/";
/// 기준점을 찍은 시각을 적어 두는 파일 (그림자 저장소 안).
const BASELINE_TIME_FILE: &str = "ide-baseline-time";
const LARGE_FILES_BEGIN: &str = "# >>> ide: 큰 파일 (자동 생성)";
const LARGE_FILES_END: &str = "# <<< ide: 큰 파일";
/// 그림자 저장소에 쓰는 동안 OS 파일 잠금을 거는 파일 (그림자 저장소 안). git은 이 파일을 쓰지 않는다.
const WRITE_GUARD_FILE: &str = "ide-write-guard";
/// 쓰기 잠금을 잡은 뒤 남아 있으면 지우는 git 잠금 파일 (그림자 저장소 기준). `refs/` 아래 `*.lock`도 지운다.
const GIT_LOCK_FILES: &[&str] = &["index.lock", "HEAD.lock", "config.lock", "packed-refs.lock"];

/// 그림자 저장소. 복제해도 같은 저장소를 가리킨다.
#[derive(Debug, Clone)]
pub struct ReviewRepo {
    inner: Arc<Inner>,
}

#[derive(Debug)]
struct Inner {
    project: Project,
    git_dir: PathBuf,
    /// 이 프로세스 안에서 쓰는 git 명령(add, write-tree, update-ref)이 겹치지 않게 한다.
    /// 다른 프로세스와는 [`WRITE_GUARD_FILE`]의 OS 잠금으로 막는다.
    index_lock: Mutex<()>,
}

/// 그림자 저장소 쓰기 잠금. 놓으면(drop) 프로세스 안 잠금과 OS 파일 잠금이 함께 풀린다.
struct WriteGuard<'a> {
    _in_process: MutexGuard<'a, ()>,
    /// 닫히면 OS가 잠금을 푼다 (프로세스가 갑자기 꺼져도).
    _file: std::fs::File,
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

/// git이 출력하는 경로(항상 `/`)를 이 OS의 경로로.
fn git_path(s: &str) -> PathBuf {
    s.split('/').collect()
}

/// 이 OS의 상대 경로를 git pathspec(`/`)으로.
fn to_git_path(p: &Path) -> String {
    p.components()
        .map(|c| c.as_os_str().to_string_lossy())
        .collect::<Vec<_>>()
        .join("/")
}

impl ReviewRepo {
    /// `.ide/shadow.git`을 열거나 만든다. 처음 만들 때는 지금 상태를 기준점으로 잡는다.
    pub fn open(project: &Project) -> Result<ReviewRepo, ReviewError> {
        let git_dir = project.root().join(".ide").join("shadow.git");
        let repo = ReviewRepo {
            inner: Arc::new(Inner {
                project: project.clone(),
                git_dir,
                index_lock: Mutex::new(()),
            }),
        };
        if !repo.inner.git_dir.join("HEAD").exists() {
            repo.init()?;
        }
        repo.exclude_ide_from_user_git();
        if repo.read_ref(BASELINE_REF)?.is_none() {
            repo.refresh_large_file_excludes()?;
            let tree = repo.snapshot()?;
            repo.set_baseline(&tree)?;
        }
        Ok(repo)
    }

    fn root(&self) -> &Path {
        self.inner.project.root()
    }

    /// 그림자 저장소에 git 명령을 실행하고 stdout을 돌려준다.
    fn git<I, S>(&self, args: I) -> Result<Vec<u8>, ReviewError>
    where
        I: IntoIterator<Item = S>,
        S: AsRef<std::ffi::OsStr>,
    {
        let mut cmd = Command::new("git");
        cmd.arg("--git-dir")
            .arg(&self.inner.git_dir)
            .arg("--work-tree")
            .arg(self.root())
            // 사용자 설정(autocrlf 등)이 기준점 내용을 바꾸지 않게 이 저장소 설정만 쓴다.
            .args([
                "-c",
                "core.autocrlf=false",
                "-c",
                "core.safecrlf=false",
                "-c",
                "core.quotepath=false",
                "-c",
                "core.fsmonitor=false",
                "-c",
                "core.longpaths=true",
                "-c",
                "core.precomposeunicode=true",
                "-c",
                "diff.renames=true",
            ])
            .args(args)
            .current_dir(self.root())
            .env("GIT_TERMINAL_PROMPT", "0")
            .env_remove("GIT_DIR")
            .env_remove("GIT_WORK_TREE")
            .env_remove("GIT_INDEX_FILE");
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            const CREATE_NO_WINDOW: u32 = 0x0800_0000;
            cmd.creation_flags(CREATE_NO_WINDOW);
        }
        let out = cmd.output().map_err(|e| {
            if e.kind() == io::ErrorKind::NotFound {
                ReviewError::GitMissing
            } else {
                ReviewError::Io(e)
            }
        })?;
        if !out.status.success() {
            let msg = String::from_utf8_lossy(&out.stderr).trim().to_string();
            return Err(ReviewError::Git(msg));
        }
        Ok(out.stdout)
    }

    fn git_text<I, S>(&self, args: I) -> Result<String, ReviewError>
    where
        I: IntoIterator<Item = S>,
        S: AsRef<std::ffi::OsStr>,
    {
        Ok(String::from_utf8_lossy(&self.git(args)?).trim().to_string())
    }

    fn init(&self) -> Result<(), ReviewError> {
        std::fs::create_dir_all(&self.inner.git_dir)?;
        let out = Command::new("git")
            .arg("init")
            .arg("--quiet")
            .arg("--bare")
            .arg(&self.inner.git_dir)
            .output()
            .map_err(|e| {
                if e.kind() == io::ErrorKind::NotFound {
                    ReviewError::GitMissing
                } else {
                    ReviewError::Io(e)
                }
            })?;
        if !out.status.success() {
            return Err(ReviewError::Git(
                String::from_utf8_lossy(&out.stderr).trim().to_string(),
            ));
        }
        // 작업 폴더를 쓰는 저장소로 바꾸고, 자동 정리는 git 기본값에 맡긴다.
        self.git(["config", "core.bare", "false"])?;
        self.write_exclude(&[])?;
        Ok(())
    }

    /// 그림자 저장소 `info/exclude`: 항상 무시 목록 + 큰 파일 목록.
    fn write_exclude(&self, large_files: &[String]) -> Result<(), ReviewError> {
        let info = self.inner.git_dir.join("info");
        std::fs::create_dir_all(&info)?;
        let mut s = String::from("# IDE 그림자 저장소: 기준점에 넣지 않을 것\n");
        for name in ALWAYS_IGNORED {
            s.push_str(name);
            s.push_str("/\n");
        }
        s.push_str(LARGE_FILES_BEGIN);
        s.push('\n');
        for f in large_files {
            // 맨 앞 `/`로 프로젝트 맨 위 기준 경로임을 나타낸다.
            s.push('/');
            s.push_str(f);
            s.push('\n');
        }
        s.push_str(LARGE_FILES_END);
        s.push('\n');
        std::fs::write(info.join("exclude"), s)?;
        Ok(())
    }

    /// 5MB 넘는 파일을 찾아 무시 목록을 새로 쓴다. 기준점을 새로 잡을 때만 부른다 (전체 폴더를 훑는다).
    fn refresh_large_file_excludes(&self) -> Result<(), ReviewError> {
        let root = self.root();
        let large: Vec<String> = self
            .inner
            .project
            .scan_files()
            .paths()
            .iter()
            .filter(|p| std::fs::metadata(root.join(p)).is_ok_and(|m| m.len() > MAX_FILE_BYTES))
            .map(|p| to_git_path(p))
            .collect();
        self.write_exclude(&large)
    }

    /// 프로젝트가 git 저장소면 그 저장소의 `.git/info/exclude`에 `.ide/`를 넣는다 (한 번만).
    fn exclude_ide_from_user_git(&self) {
        let dot_git = self.root().join(".git");
        if !dot_git.is_dir() {
            return;
        }
        let exclude = dot_git.join("info").join("exclude");
        let current = std::fs::read_to_string(&exclude).unwrap_or_default();
        if current
            .lines()
            .any(|l| l.trim() == ".ide/" || l.trim() == "/.ide/")
        {
            return;
        }
        let mut next = current;
        if !next.is_empty() && !next.ends_with('\n') {
            next.push('\n');
        }
        next.push_str("# IDE 데이터 폴더\n/.ide/\n");
        let _ = std::fs::create_dir_all(dot_git.join("info"));
        let _ = std::fs::write(&exclude, next);
    }

    /// 쓰기 잠금을 잡고, 꺼진 IDE가 남긴 git 잠금 파일을 지운다.
    ///
    /// 같은 프로젝트를 연 다른 IDE가 쓰는 중이면 끝날 때까지 기다린다. 잠금을 잡았다면 이 저장소에 쓰는
    /// 살아 있는 IDE는 없으므로 남은 git 잠금 파일은 버려진 것이다. 블로킹 (백그라운드에서만 부른다).
    fn write_guard(&self) -> Result<WriteGuard<'_>, ReviewError> {
        let in_process = self
            .inner
            .index_lock
            .lock()
            .unwrap_or_else(|p| p.into_inner());
        let file = std::fs::OpenOptions::new()
            .create(true)
            .write(true)
            .truncate(false)
            .open(self.inner.git_dir.join(WRITE_GUARD_FILE))?;
        file.lock()?;
        remove_stale_git_locks(&self.inner.git_dir)?;
        Ok(WriteGuard {
            _in_process: in_process,
            _file: file,
        })
    }

    /// 지금 작업 폴더를 tree로 찍는다.
    fn snapshot(&self) -> Result<String, ReviewError> {
        let _guard = self.write_guard()?;
        self.git(["add", "--all", "--", "."])?;
        self.git_text(["write-tree"])
    }

    fn read_ref(&self, name: &str) -> Result<Option<String>, ReviewError> {
        match self.git(["rev-parse", "--verify", "--quiet", name]) {
            Ok(out) => Ok(Some(String::from_utf8_lossy(&out).trim().to_string())),
            // 없는 ref면 git은 실패 코드만 낸다.
            Err(ReviewError::Git(_)) => Ok(None),
            Err(e) => Err(e),
        }
    }

    fn set_baseline(&self, tree: &str) -> Result<Baseline, ReviewError> {
        let _guard = self.write_guard()?;
        let now = SystemTime::now();
        let secs = now.duration_since(UNIX_EPOCH).unwrap_or_default().as_secs();
        self.git(["update-ref", BASELINE_REF, tree])?;
        self.git(["update-ref", &format!("{REVIEWED_PREFIX}{secs:012}"), tree])?;
        std::fs::write(
            self.inner.git_dir.join(BASELINE_TIME_FILE),
            format!("{tree} {secs}\n"),
        )?;
        self.prune_reviewed()?;
        // 느슨한 객체가 쌓였으면 git이 알아서 묶는다 (필요 없으면 바로 끝남). 실패해도 기준점에는 영향 없음.
        // 뒤로 빠져 돌면 쓰기 잠금을 놓은 뒤에도 git 잠금 파일을 쥐고 있을 수 있어 앞에서 끝까지 돌린다.
        let _ = self.git(["-c", "gc.autoDetach=false", "gc", "--auto", "--quiet"]);
        Ok(Baseline {
            tree: tree.to_string(),
            created_at: UNIX_EPOCH + Duration::from_secs(secs),
        })
    }

    fn prune_reviewed(&self) -> Result<(), ReviewError> {
        let list = self.git_text(["for-each-ref", "--format=%(refname)", REVIEWED_PREFIX])?;
        let mut refs: Vec<&str> = list.lines().filter(|l| !l.is_empty()).collect();
        refs.sort();
        if refs.len() > KEEP_REVIEWED {
            for old in &refs[..refs.len() - KEEP_REVIEWED] {
                self.git(["update-ref", "-d", old])?;
            }
        }
        Ok(())
    }

    pub fn baseline(&self) -> Result<Baseline, ReviewError> {
        let tree = self
            .read_ref(BASELINE_REF)?
            .ok_or_else(|| ReviewError::Git("기준점이 없음".into()))?;
        let created_at = std::fs::read_to_string(self.inner.git_dir.join(BASELINE_TIME_FILE))
            .ok()
            .and_then(|s| {
                let mut parts = s.split_whitespace();
                let t = parts.next()?;
                let secs: u64 = parts.next()?.parse().ok()?;
                (t == tree).then(|| UNIX_EPOCH + Duration::from_secs(secs))
            })
            .unwrap_or(UNIX_EPOCH);
        Ok(Baseline { tree, created_at })
    }

    /// "검토 완료": 지금 상태를 새 기준점으로.
    pub fn mark_reviewed(&self) -> Result<Baseline, ReviewError> {
        self.refresh_large_file_excludes()?;
        let tree = self.snapshot()?;
        self.set_baseline(&tree)
    }

    /// 기준점 이후 바뀐 파일. 지금 상태를 찍어서 비교한다.
    pub fn changes(&self) -> Result<ChangeSet, ReviewError> {
        let baseline = self.baseline()?;
        let current_tree = self.snapshot()?;
        let files = if current_tree == baseline.tree {
            Vec::new()
        } else {
            self.diff_files(&baseline.tree, &current_tree)?
        };
        Ok(ChangeSet {
            baseline,
            current_tree,
            files,
        })
    }

    fn diff_files(&self, base: &str, current: &str) -> Result<Vec<FileChange>, ReviewError> {
        let names = self.git([
            "diff-tree",
            "-r",
            "-M",
            "--name-status",
            "-z",
            base,
            current,
        ])?;
        let stats = self.git(["diff-tree", "-r", "-M", "--numstat", "-z", base, current])?;
        let mut files = parse_name_status(&names);
        let numbers = parse_numstat(&stats);
        for f in &mut files {
            if let Some(&(add, del, binary)) = numbers.get(&f.path) {
                f.additions = add;
                f.deletions = del;
                f.binary = binary;
            }
        }
        files.sort_by(|a, b| a.path.cmp(&b.path));
        Ok(files)
    }

    /// 파일 하나의 패치. 파일 인코딩에 맞춰 글자로 바꿔 준다.
    pub fn file_patch(
        &self,
        changes: &ChangeSet,
        path: &Path,
        options: DiffOptions,
    ) -> Result<FilePatch, ReviewError> {
        let change = changes.files.iter().find(|f| f.path == path);
        let mut args: Vec<String> = vec![
            "diff-tree".into(),
            "-p".into(),
            "-M".into(),
            "--no-color".into(),
            "--no-ext-diff".into(),
        ];
        if options.ignore_whitespace {
            args.push("--ignore-all-space".into());
        }
        if options.ignore_line_endings {
            args.push("--ignore-cr-at-eol".into());
        }
        args.push(changes.baseline.tree.clone());
        args.push(changes.current_tree.clone());
        args.push("--".into());
        if let Some(old) = change.and_then(|c| c.old_path.as_ref()) {
            args.push(to_git_path(old));
        }
        args.push(to_git_path(path));
        let raw = self.git(&args)?;

        // 인코딩: 지금 파일(지웠으면 기준점의 파일)에서 알아낸다.
        let sample = match std::fs::read(self.root().join(path)) {
            Ok(bytes) => bytes,
            Err(_) => self
                .git([
                    "cat-file",
                    "-p",
                    &format!("{}:{}", changes.baseline.tree, to_git_path(path)),
                ])
                .unwrap_or_default(),
        };
        let encoding = text::decode(&sample).format.encoding();
        let binary = change.is_some_and(|c| c.binary)
            || raw.split(|&b| b == b'\n').any(|line| {
                line.starts_with(b"Binary files ") || line.starts_with(b"GIT binary patch")
            });
        if binary {
            return Ok(FilePatch {
                patch: String::new(),
                encoding,
                binary: true,
            });
        }
        let decoded = match encoding {
            Encoding::Cp949 => encoding_rs::EUC_KR
                .decode_without_bom_handling(&raw)
                .0
                .into_owned(),
            _ => String::from_utf8_lossy(&raw).into_owned(),
        };
        // CRLF 파일의 패치 줄 끝 \r을 지운다. BOM 글자도 화면에 보이지 않게 뺀다.
        let patch = decoded.replace("\r\n", "\n").replace('\u{FEFF}', "");
        Ok(FilePatch {
            patch,
            encoding,
            binary: false,
        })
    }
}

/// 그림자 저장소에 남은 git 잠금 파일을 지운다. 쓰기 잠금을 잡은 뒤에만 부른다.
/// 지우지 못하면(아직 그 파일을 연 git이 돌고 있는 경우 등) 오류를 돌려준다.
fn remove_stale_git_locks(git_dir: &Path) -> Result<(), ReviewError> {
    let mut found: Vec<PathBuf> = GIT_LOCK_FILES
        .iter()
        .map(|name| git_dir.join(name))
        .filter(|p| p.is_file())
        .collect();
    collect_lock_files(&git_dir.join("refs"), &mut found);
    for path in found {
        match std::fs::remove_file(&path) {
            Ok(()) => {}
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            Err(e) => {
                return Err(ReviewError::Io(io::Error::new(
                    e.kind(),
                    format!(
                        "그림자 저장소의 남은 잠금 파일을 지우지 못함 ({}): {e}",
                        path.display()
                    ),
                )));
            }
        }
    }
    Ok(())
}

/// `dir` 아래(하위 폴더 포함)의 `*.lock` 파일을 모은다.
fn collect_lock_files(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        match entry.file_type() {
            Ok(t) if t.is_dir() => collect_lock_files(&path, out),
            Ok(t) if t.is_file() && path.extension().is_some_and(|e| e == "lock") => out.push(path),
            _ => {}
        }
    }
}

/// `git diff-tree --name-status -z` 결과를 읽는다.
fn parse_name_status(out: &[u8]) -> Vec<FileChange> {
    let mut fields = out
        .split(|&b| b == 0)
        .map(|f| String::from_utf8_lossy(f).into_owned());
    let mut files = Vec::new();
    while let Some(status) = fields.next() {
        if status.is_empty() {
            continue;
        }
        let kind = status.chars().next().unwrap_or('M');
        let (status, old_path, path) = match kind {
            'R' | 'C' => {
                let old = fields.next().unwrap_or_default();
                let new = fields.next().unwrap_or_default();
                (ChangeStatus::Renamed, Some(git_path(&old)), git_path(&new))
            }
            'A' => (
                ChangeStatus::Added,
                None,
                git_path(&fields.next().unwrap_or_default()),
            ),
            'D' => (
                ChangeStatus::Deleted,
                None,
                git_path(&fields.next().unwrap_or_default()),
            ),
            _ => (
                ChangeStatus::Modified,
                None,
                git_path(&fields.next().unwrap_or_default()),
            ),
        };
        files.push(FileChange {
            path,
            old_path,
            status,
            additions: 0,
            deletions: 0,
            binary: false,
        });
    }
    files
}

/// `git diff-tree --numstat -z` 결과를 읽는다. 경로(바뀐 뒤 이름) → (추가, 삭제, 바이너리).
fn parse_numstat(out: &[u8]) -> BTreeMap<PathBuf, (u32, u32, bool)> {
    let mut map = BTreeMap::new();
    let mut fields = out.split(|&b| b == 0);
    while let Some(field) = fields.next() {
        if field.is_empty() {
            continue;
        }
        let text = String::from_utf8_lossy(field);
        let mut parts = text.splitn(3, '\t');
        let add = parts.next().unwrap_or("0");
        let del = parts.next().unwrap_or("0");
        let rest = parts.next().unwrap_or("");
        let path = if rest.is_empty() {
            // 이름 바뀜: 경로가 비어 있고 다음 두 칸이 원래 이름과 바뀐 이름.
            let _old = fields.next();
            String::from_utf8_lossy(fields.next().unwrap_or_default()).into_owned()
        } else {
            rest.to_string()
        };
        let binary = add == "-" || del == "-";
        map.insert(
            git_path(&path),
            (add.parse().unwrap_or(0), del.parse().unwrap_or(0), binary),
        );
    }
    map
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// 샘플 게임 서버를 임시 폴더에 복사한다 (샘플 폴더에 `.ide/`가 생기지 않게).
    pub(crate) fn copy_sample() -> tempfile::TempDir {
        let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../samples/game-server");
        let dir = tempfile::tempdir().unwrap();
        copy_dir(&src, dir.path());
        dir
    }

    fn copy_dir(from: &Path, to: &Path) {
        std::fs::create_dir_all(to).unwrap();
        for entry in std::fs::read_dir(from).unwrap() {
            let entry = entry.unwrap();
            let target = to.join(entry.file_name());
            if entry.file_type().unwrap().is_dir() {
                if entry.file_name() == ".ide" || entry.file_name() == "generated" {
                    continue;
                }
                copy_dir(&entry.path(), &target);
            } else {
                std::fs::copy(entry.path(), target).unwrap();
            }
        }
    }

    fn open(dir: &tempfile::TempDir) -> (Project, ReviewRepo) {
        let project = Project::open(dir.path()).unwrap();
        let repo = ReviewRepo::open(&project).unwrap();
        (project, repo)
    }

    fn statuses(set: &ChangeSet) -> Vec<(String, ChangeStatus)> {
        set.files
            .iter()
            .map(|f| (to_git_path(&f.path), f.status))
            .collect()
    }

    #[test]
    fn fresh_repo_has_no_changes() {
        let dir = copy_sample();
        let (project, repo) = open(&dir);
        assert!(project.root().join(".ide/shadow.git/HEAD").exists());
        let set = repo.changes().unwrap();
        assert!(set.files.is_empty(), "{:?}", set.files);
        assert_eq!(set.baseline.tree, set.current_tree);
    }

    #[test]
    fn reports_added_modified_deleted_renamed() {
        let dir = copy_sample();
        let (project, repo) = open(&dir);
        let root = project.root();
        std::fs::write(root.join("src/game/Guild.cpp"), "// 길드\nint guild;\n").unwrap();
        let player = root.join("src/game/Player.cpp");
        let mut text = std::fs::read_to_string(&player).unwrap();
        text.push_str("// 추가한 줄\n");
        std::fs::write(&player, text).unwrap();
        std::fs::remove_file(root.join("src/main.cpp")).unwrap();
        std::fs::rename(
            root.join("src/game/Inventory.cpp"),
            root.join("src/game/Bag.cpp"),
        )
        .unwrap();

        let set = repo.changes().unwrap();
        assert_eq!(
            statuses(&set),
            [
                ("src/game/Bag.cpp".to_string(), ChangeStatus::Renamed),
                ("src/game/Guild.cpp".to_string(), ChangeStatus::Added),
                ("src/game/Player.cpp".to_string(), ChangeStatus::Modified),
                ("src/main.cpp".to_string(), ChangeStatus::Deleted),
            ]
        );
        let bag = &set.files[0];
        assert_eq!(
            bag.old_path.as_deref(),
            Some(Path::new("src/game/Inventory.cpp"))
        );
        let player = &set.files[2];
        assert_eq!((player.additions, player.deletions), (1, 0));
        let guild = &set.files[1];
        assert_eq!(guild.additions, 2);
    }

    #[test]
    fn mark_reviewed_clears_changes() {
        let dir = copy_sample();
        let (project, repo) = open(&dir);
        let first = repo.baseline().unwrap();
        std::fs::write(project.root().join("src/new.cpp"), "int x;\n").unwrap();
        assert_eq!(repo.changes().unwrap().files.len(), 1);
        let next = repo.mark_reviewed().unwrap();
        assert_ne!(first.tree, next.tree);
        assert!(repo.changes().unwrap().files.is_empty());
        // 다시 열어도 기준점이 유지된다.
        let reopened = ReviewRepo::open(&project).unwrap();
        assert_eq!(reopened.baseline().unwrap().tree, next.tree);
        assert!(next.created_at > UNIX_EPOCH);
    }

    #[test]
    fn stale_git_locks_from_crashed_ide_are_removed() {
        // 기준점을 만들다 IDE가 꺼져 잠금 파일만 남은 상태: 다시 열면 지우고 기준점을 만든다.
        let dir = copy_sample();
        let git_dir = dir.path().join(".ide/shadow.git");
        let (project, repo) = open(&dir);
        drop(repo);
        std::fs::remove_file(git_dir.join("refs/ide/baseline")).unwrap();
        std::fs::write(git_dir.join("index.lock"), b"").unwrap();
        std::fs::write(git_dir.join("refs/ide/baseline.lock"), b"").unwrap();

        let repo = ReviewRepo::open(&project).unwrap();
        assert!(!git_dir.join("index.lock").exists());
        assert!(!git_dir.join("refs/ide/baseline.lock").exists());

        // 열려 있는 동안 남은 잠금 파일도 다음 갱신 때 지운다.
        std::fs::write(git_dir.join("index.lock"), b"").unwrap();
        std::fs::write(project.root().join("src/new.cpp"), "int x;\n").unwrap();
        assert_eq!(repo.changes().unwrap().files.len(), 1);
        assert!(!git_dir.join("index.lock").exists());
    }

    #[test]
    fn write_guard_excludes_other_handles() {
        // 다른 프로세스(여기서는 다른 파일 핸들)는 쓰기 잠금을 잡는 동안 잠그지 못한다.
        let dir = copy_sample();
        let (_project, repo) = open(&dir);
        let path = repo.inner.git_dir.join(WRITE_GUARD_FILE);
        let other = std::fs::OpenOptions::new().write(true).open(&path).unwrap();
        {
            let _guard = repo.write_guard().unwrap();
            assert!(matches!(
                other.try_lock(),
                Err(std::fs::TryLockError::WouldBlock)
            ));
        }
        // 놓은 뒤에는 잡을 수 있다. 다른 시험이 띄우는 자식 프로세스가 실행 직전 잠깐 핸들을 나눠 가질 수
        // 있어 바로 잡기(try_lock) 대신 기다려 잡는다.
        other.lock().unwrap();
    }

    #[test]
    fn cp949_patch_is_decoded_and_crlf_removed() {
        let dir = copy_sample();
        let (project, repo) = open(&dir);
        let path = project.root().join("src/legacy/OldItem.cpp");
        let d = text::load(&path).unwrap();
        let edited = d.text.replace("// 일반", "// 일반 등급 (수정됨)");
        text::save(&path, &edited, &d.format).unwrap();

        let set = repo.changes().unwrap();
        let patch = repo
            .file_patch(
                &set,
                Path::new("src/legacy/OldItem.cpp"),
                DiffOptions::default(),
            )
            .unwrap();
        assert_eq!(patch.encoding, Encoding::Cp949);
        assert!(!patch.binary);
        assert!(
            patch.patch.contains("-    Normal = 0,   // 일반\n"),
            "{}",
            patch.patch
        );
        assert!(
            patch
                .patch
                .contains("+    Normal = 0,   // 일반 등급 (수정됨)\n")
        );
        assert!(!patch.patch.contains('\r'));
    }

    #[test]
    fn whitespace_only_change_can_be_ignored() {
        let dir = copy_sample();
        let (project, repo) = open(&dir);
        let path = project.root().join("src/game/Player.cpp");
        let text = std::fs::read_to_string(&path).unwrap();
        std::fs::write(&path, text.replace("    x_ = x;", "        x_ = x;")).unwrap();
        let set = repo.changes().unwrap();
        let rel = Path::new("src/game/Player.cpp");
        let normal = repo.file_patch(&set, rel, DiffOptions::default()).unwrap();
        assert!(normal.patch.contains("@@"));
        let ignored = repo
            .file_patch(
                &set,
                rel,
                DiffOptions {
                    ignore_whitespace: true,
                    ..Default::default()
                },
            )
            .unwrap();
        assert!(!ignored.patch.contains("@@"), "{}", ignored.patch);
    }

    #[test]
    fn line_ending_only_change_can_be_ignored() {
        let dir = copy_sample();
        let (project, repo) = open(&dir);
        // Config.h는 CRLF 파일. LF로 바꾼다.
        let path = project.root().join("src/legacy/Config.h");
        let bytes = std::fs::read(&path).unwrap();
        let lf: Vec<u8> = String::from_utf8(bytes)
            .unwrap()
            .replace("\r\n", "\n")
            .into_bytes();
        std::fs::write(&path, lf).unwrap();
        let set = repo.changes().unwrap();
        let rel = Path::new("src/legacy/Config.h");
        let ignored = repo
            .file_patch(
                &set,
                rel,
                DiffOptions {
                    ignore_line_endings: true,
                    ..Default::default()
                },
            )
            .unwrap();
        assert!(!ignored.patch.contains("@@"), "{}", ignored.patch);
    }

    #[test]
    fn large_and_ignored_files_are_left_out() {
        let dir = copy_sample();
        let (project, repo) = open(&dir);
        let root = project.root();
        std::fs::create_dir_all(root.join("x64/Debug")).unwrap();
        std::fs::write(root.join("x64/Debug/GameServer.obj"), "obj").unwrap();
        // 5MB 넘는 파일은 기준점을 새로 잡을 때 무시 목록에 들어간다.
        std::fs::write(
            root.join("big.dat"),
            vec![b'a'; (MAX_FILE_BYTES + 1) as usize],
        )
        .unwrap();
        repo.mark_reviewed().unwrap();
        std::fs::write(
            root.join("big.dat"),
            vec![b'b'; (MAX_FILE_BYTES + 1) as usize],
        )
        .unwrap();
        std::fs::write(root.join("x64/Debug/GameServer.obj"), "obj2").unwrap();
        let set = repo.changes().unwrap();
        assert!(set.files.is_empty(), "{:?}", set.files);
        // IDE 자기 폴더도 목록에 없다.
        assert!(set.files.iter().all(|f| !f.path.starts_with(".ide")));
    }

    #[test]
    fn user_git_repo_gets_ide_excluded_once() {
        let dir = copy_sample();
        let out = Command::new("git")
            .args(["init", "--quiet"])
            .current_dir(dir.path())
            .output()
            .unwrap();
        assert!(out.status.success());
        let (project, _repo) = open(&dir);
        let _again = ReviewRepo::open(&project).unwrap();
        let exclude = std::fs::read_to_string(project.root().join(".git/info/exclude")).unwrap();
        assert_eq!(exclude.matches("/.ide/").count(), 1, "{exclude}");
        // 사용자 저장소의 상태에는 손대지 않는다 (staging 비어 있음).
        let staged = Command::new("git")
            .args(["diff", "--cached", "--name-only"])
            .current_dir(project.root())
            .output()
            .unwrap();
        assert!(staged.stdout.is_empty());
    }

    #[test]
    fn parses_name_status_with_rename() {
        let out = b"M\0src/a.cpp\0R087\0src/old.h\0src/new.h\0A\0x.cpp\0";
        let files = parse_name_status(out);
        assert_eq!(files.len(), 3);
        assert_eq!(files[1].status, ChangeStatus::Renamed);
        assert_eq!(files[1].old_path, Some(git_path("src/old.h")));
        assert_eq!(files[1].path, git_path("src/new.h"));
    }

    #[test]
    fn parses_numstat_with_rename_and_binary() {
        let out = b"3\t1\tsrc/a.cpp\0-\t-\timg.png\0" as &[u8];
        let mut with_rename = out.to_vec();
        with_rename.extend_from_slice(b"2\t0\t\0src/old.h\0src/new.h\0");
        let map = parse_numstat(&with_rename);
        assert_eq!(map[&git_path("src/a.cpp")], (3, 1, false));
        assert_eq!(map[&git_path("img.png")], (0, 0, true));
        assert_eq!(map[&git_path("src/new.h")], (2, 0, false));
    }
}
