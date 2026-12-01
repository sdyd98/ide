//! 심볼 색인과 탐색: 정의로 이동, 참조 찾기, 파일 구조, 헤더↔소스 (docs/stage4-contract.md 3장).
//!
//! - 빌드 설정 없이 `tree-sitter-cpp`로 파일마다 클래스·함수·멤버를 뽑는다.
//! - 파싱 전에 매크로를 같은 길이의 공백으로 바꾼다 (자동 규칙 + `.ide/macros.txt`).
//! - 참조 찾기는 단어 검색 → 구문 노드로 걸러 흔한 이름의 잡음을 줄인다.
//!
//! 줄은 1부터, 열(`col`)은 0부터 그 줄 안의 UTF-8 바이트 위치.

use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Arc, RwLock};

use crate::project::{FileIndex, Project};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SymbolKind {
    Namespace,
    Class,
    Struct,
    Union,
    Enum,
    EnumMember,
    Function,
    Method,
    Field,
    Variable,
    TypeAlias,
    Macro,
    /// 지역 변수·매개변수. 색인에는 없고 `lookup`이 그 파일에서 찾아 준다.
    Local,
}

impl SymbolKind {
    pub fn label(self) -> &'static str {
        match self {
            SymbolKind::Namespace => "네임스페이스",
            SymbolKind::Class => "클래스",
            SymbolKind::Struct => "구조체",
            SymbolKind::Union => "공용체",
            SymbolKind::Enum => "열거형",
            SymbolKind::EnumMember => "열거 값",
            SymbolKind::Function => "함수",
            SymbolKind::Method => "멤버 함수",
            SymbolKind::Field => "멤버 변수",
            SymbolKind::Variable => "변수",
            SymbolKind::TypeAlias => "타입 별칭",
            SymbolKind::Macro => "매크로",
            SymbolKind::Local => "지역 변수",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Symbol {
    /// 예: "OnLogin".
    pub name: String,
    /// 예: "PacketHandler", "game::Player" (네임스페이스::클래스). `Local`이면 속한 함수.
    pub scope: Option<String>,
    pub kind: SymbolKind,
    /// 프로젝트 기준 상대 경로.
    pub path: PathBuf,
    /// 이름이 있는 줄 (1부터).
    pub line: u32,
    /// 이름 시작 (0부터, UTF-8 바이트).
    pub col: u32,
    /// 본문 끝 줄. 본문이 없으면 `line`과 같다. `Local`이면 속한 함수의 끝 줄.
    pub end_line: u32,
    /// 함수 본문·클래스 본문이 있음.
    pub is_definition: bool,
    /// `.ide/macros.txt` 규칙으로 찾음.
    pub from_macro: bool,
}

impl Symbol {
    /// 예: "PacketHandler::OnLogin".
    pub fn qualified_name(&self) -> String {
        match &self.scope {
            Some(s) => format!("{s}::{}", self.name),
            None => self.name.clone(),
        }
    }
}

/// 파싱 전에 지울 매크로 (`.ide/macros.txt`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct MacroRules {
    rules: Vec<MacroRule>,
}

// 뼈대: stage4-engine 구현에서 쓴다.
#[allow(dead_code)]
#[derive(Debug, Clone, PartialEq, Eq)]
enum MacroRule {
    /// 이름만 지운다.
    Name(String),
    /// 이름과 괄호 안까지 지운다. `defines`가 있으면 n번째(1부터) 값을 그 종류의 심볼로 색인한다.
    Call {
        name: String,
        defines: Option<(SymbolKind, usize)>,
    },
}

impl MacroRules {
    /// 파일이 없으면 기본값 (자동 규칙만). 두 번째 값은 잘못된 줄 경고.
    pub fn load(project: &Project) -> io::Result<(MacroRules, Vec<String>)> {
        let _ = project;
        todo!("4단계: Claude 구현 중 (stage4-engine)")
    }

    pub fn parse(text: &str) -> (MacroRules, Vec<String>) {
        let _ = text;
        todo!("4단계: Claude 구현 중 (stage4-engine)")
    }

    /// 파일이 없으면 설명 주석이 든 파일을 만들고 경로(절대)를 돌려준다.
    pub fn ensure_file(project: &Project) -> io::Result<PathBuf> {
        let _ = project;
        todo!("4단계: Claude 구현 중 (stage4-engine)")
    }
}

/// 심볼 검색 범위.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SymbolFilter {
    All,
    /// 클래스·구조체·공용체·열거형·타입 별칭만 (클래스로 이동).
    Types,
}

/// 파일 구조 한 항목. 파일 안 순서, `depth` 0이 맨 바깥.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OutlineItem {
    pub symbol: Symbol,
    pub depth: u32,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SymbolMatch {
    pub symbol: Symbol,
    pub score: u32,
    /// `qualified_name()` 안에서 맞은 글자 위치.
    pub indices: Vec<usize>,
}

/// 커서 아래 이름을 찾은 결과.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Lookup {
    pub name: String,
    /// 좋은 순. 사용처 → 정의, 정의 → 선언, 선언 → 정의.
    pub targets: Vec<Symbol>,
    /// 커서가 정의나 선언 그 자체 위에 있음.
    pub on_declaration: bool,
    /// 커서가 선언·정의 위일 때 그 심볼. `targets`가 비었을 때 참조 찾기 대상.
    pub here: Option<Symbol>,
    /// 같은 이름이 여러 클래스에 있어 좁히지 못함.
    pub ambiguous: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum UsageKind {
    Call,
    Definition,
    Declaration,
    Other,
}

impl UsageKind {
    pub fn label(self) -> &'static str {
        match self {
            UsageKind::Call => "호출",
            UsageKind::Definition => "정의",
            UsageKind::Declaration => "선언",
            UsageKind::Other => "사용",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Usage {
    pub path: PathBuf,
    pub line: u32,
    pub col: u32,
    /// 이름 길이 (바이트).
    pub len: u32,
    pub kind: UsageKind,
    /// false: 다른 클래스의 같은 이름일 수 있음.
    pub sure: bool,
    /// 그 줄 (앞뒤 공백 뺌).
    pub line_text: String,
    /// 이 사용이 들어 있는 함수. 예: "PacketHandler::OnLogin".
    pub container: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Usages {
    pub target: Symbol,
    /// 파일 경로 → 줄 순.
    pub items: Vec<Usage>,
    /// 다른 클래스의 같은 이름이라 뺀 개수.
    pub hidden_other_class: usize,
}

/// 심볼 색인. 복제해도 같은 색인을 가리킨다.
#[derive(Debug, Clone)]
pub struct SymbolIndex {
    inner: Arc<RwLock<IndexState>>,
}

// 뼈대: stage4-engine 구현에서 쓴다.
#[allow(dead_code)]
#[derive(Debug)]
struct IndexState {
    project: Project,
    rules: MacroRules,
}

impl SymbolIndex {
    /// 빈 색인. 바로 돌아온다.
    pub fn new(project: &Project, rules: MacroRules) -> SymbolIndex {
        SymbolIndex {
            inner: Arc::new(RwLock::new(IndexState {
                project: project.clone(),
                rules,
            })),
        }
    }

    /// 전체 색인 (블로킹). `progress(끝난 파일 수, 전체)`.
    pub fn build(&self, progress: impl FnMut(usize, usize)) {
        let _ = progress;
        todo!("4단계: Claude 구현 중 (stage4-engine)")
    }

    pub fn is_ready(&self) -> bool {
        todo!("4단계: Claude 구현 중 (stage4-engine)")
    }

    pub fn set_rules(&self, rules: MacroRules) {
        self.inner.write().unwrap().rules = rules;
    }

    pub fn update_file(&self, path: &Path) {
        let _ = path;
        todo!("4단계: Claude 구현 중 (stage4-engine)")
    }

    pub fn remove_file(&self, path: &Path) {
        let _ = path;
        todo!("4단계: Claude 구현 중 (stage4-engine)")
    }

    pub fn file_count(&self) -> usize {
        todo!("4단계: Claude 구현 중 (stage4-engine)")
    }

    pub fn symbol_count(&self) -> usize {
        todo!("4단계: Claude 구현 중 (stage4-engine)")
    }

    pub fn outline(&self, path: &Path, file_text: &str) -> Vec<OutlineItem> {
        let _ = (path, file_text);
        todo!("4단계: Claude 구현 중 (stage4-engine)")
    }

    pub fn search(&self, query: &str, filter: SymbolFilter, limit: usize) -> Vec<SymbolMatch> {
        let _ = (query, filter, limit);
        todo!("4단계: Claude 구현 중 (stage4-engine)")
    }

    pub fn lookup(&self, path: &Path, file_text: &str, line: u32, col: u32) -> Option<Lookup> {
        let _ = (path, file_text, line, col);
        todo!("4단계: Claude 구현 중 (stage4-engine)")
    }

    pub fn usages_of(&self, target: &Symbol) -> Usages {
        let _ = target;
        todo!("4단계: Claude 구현 중 (stage4-engine)")
    }

    pub fn symbols_in_lines(
        &self,
        path: &Path,
        file_text: &str,
        ranges: &[(u32, u32)],
    ) -> Vec<Symbol> {
        let _ = (path, file_text, ranges);
        todo!("4단계: Claude 구현 중 (stage4-engine)")
    }
}

/// 헤더↔소스 짝. 좋은 순 (같은 폴더 먼저).
pub fn counterparts(files: &FileIndex, path: &Path) -> Vec<PathBuf> {
    let _ = (files, path);
    todo!("4단계: Claude 구현 중 (stage4-engine)")
}

/// 색인 대상 확장자인지.
pub fn is_cpp_file(path: &Path) -> bool {
    matches!(
        path.extension()
            .and_then(|e| e.to_str())
            .map(str::to_ascii_lowercase)
            .as_deref(),
        Some("h" | "hpp" | "hxx" | "hh" | "inl" | "ipp" | "c" | "cc" | "cpp" | "cxx")
    )
}
