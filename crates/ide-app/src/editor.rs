//! 중앙 멀티 탭 코드 에디터 및 비교 화면 (`Entity<EditorWorkspace>`).
//!
//! - 일반 편집 탭: `gpui-component`의 `Editor` + `syntax::register_cpp()`(Visual Assist 색)를 쓴다.
//! - 비교 탭(2단계): `gpui-component`의 `Diff`를 쓰며 기본 좌우(`Split`), 한 줄(`Unified`) 전환,
//!   공백·줄바꿈 무시 토글, 이전/다음 변경 이동, 줄 클릭 시 편집 탭 해당 줄 이동을 지원한다.
//! - 파일 읽기·저장은 `ide_core::text::{load, save}`를 백그라운드 실행기에서 호출한다.
//! - `is_lossy()` 파일은 원본 보호를 위해 읽기 전용으로 열고 상단에 알림 막대를 띄운다.
//! - 1MB 이상 큰 파일은 첫 화면 지연을 막으려고 구문 강조·접기를 끈 채로 열고,
//!   원할 때 버튼으로 켤 수 있게 한다(docs/stage1-contract.md 3-9).
//! - LLM이 파일을 고치면(`FileEvent::Changed`) 저장 안 한 편집이 없을 때 조용히 다시 읽는다.

use std::cell::Cell;
use std::collections::{HashMap, HashSet};
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::{Duration, Instant};

use gpui_kit::assets::IconName;
use gpui_kit::base::input::{FoldRange, InputEditsEvent};
use gpui_kit::component::Icon;
use gpui_kit::component::diff::{
    Diff, DiffAnnotation, DiffFile, DiffHoverHighlight, DiffLinePosition, DiffLineRange, DiffMode,
    DiffSide, DiffState,
};
use gpui_kit::component::input::{
    Editor, EditorState, GutterStyle, InputEvent, InputHitArea, LineDecorationCollection, Position,
    RangeDecoration, RangeDecorationCollection, RangeDecorationStyle, RopeExt as _, Textarea,
    TextareaState, default_context_menu,
};
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::{prelude::*, *};
use ide_core::build::Diagnostic as BuildDiagnostic;
use ide_core::notes::{Note, NoteStatus};
use ide_core::review::{ChangeSet, ChangeStatus, DiffOptions, FileChange, FilePatch};
use ide_core::symbols::{self, OutlineItem, Symbol, SymbolKind};
use ide_core::text::{self, Encoding, TextFormat};

use crate::build_diagnostics::{
    BuildDiagLineDecorations, TrackedDiagnostic, build_gpui_diagnostics, shift_tracked_for_edits,
    tracked_for_file,
};
use crate::changes_panel::{default_diff_options, normalize_rel_path, status_visual};
use crate::clangd_ui::{format_missing_includes_banner, normalize_clangd_path_key};
use crate::editor_folding;
use crate::keymap;
use crate::nav_history::NavLocation;
use crate::note_decorations::{
    NoteLineDecorations, composer_annotation_id, diff_annotation_for_note, note_annotation_id,
    resolve_diff_range_lines, selection_line_range,
};
use crate::notes_panel::{format_line_range, note_status_color};
use crate::symbols_ui::{byte_col_to_char_col, extract_changed_line_ranges, symbol_kind_visual};
use crate::theme::{self, *};

/// 이 크기 이상이면 첫 화면 지연을 줄이기 위해 구문 강조·접기를 끄고 연다 (1MB).
pub const LARGE_FILE_BYTES: usize = 1024 * 1024;
/// 내가 저장한 직후 감시 이벤트가 돌아와 불필요하게 다시 읽는 것을 막는 유예 시간.
const SELF_SAVE_GRACE: Duration = Duration::from_secs(1);
/// 최근 파일 목록 최대 보관 수.
const MAX_RECENT_FILES: usize = 50;

/// 활성 편집 탭의 가벼운 경로·커서 메타 정보 (본문 텍스트 복사 없음, 구조 창 커서 추적·가드용).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ActiveFileMeta {
    pub abs_path: PathBuf,
    pub file_name: String,
    /// 1-based 줄 번호.
    pub line: u32,
}

/// 활성 편집 탭의 커서·버퍼 스냅샷 (4단계 심볼 탐색 입력용).
#[derive(Debug, Clone)]
pub struct ActiveFileContext {
    pub abs_path: PathBuf,
    pub relative_path: PathBuf,
    pub file_name: String,
    pub text: String,
    /// 1-based 줄 번호.
    pub line: u32,
    /// 0-based UTF-8 바이트 열.
    pub col: u32,
    /// 커서의 창 좌표 (사용처·후보 팝업 앵커).
    pub caret_anchor: Option<Point<Pixels>>,
}

/// 비교 탭의 바뀐 줄 범위 스냅샷 (`symbols_in_lines` 계산 입력용).
#[derive(Debug, Clone)]
pub struct DiffChangedTarget {
    pub relative_path: PathBuf,
    pub generation: u64,
    pub changed_ranges: Vec<(u32, u32)>,
}

/// 에디터에서 워크벤치로 알리는 이벤트.
pub enum EditorWorkspaceEvent {
    /// 상태바 정보(경로, 줄:열, 인코딩, 줄바꿈, 비교 요약) 또는 활성 비교 탭이 바뀜.
    StatusChanged,
    /// 비교 탭 상단에서 공백 무시 / 줄바꿈 무시 토글을 바꿈.
    DiffOptionsChanged(DiffOptions),
    /// 비교 탭의 줄 클릭 또는 "편집기로 열기" 버튼으로 편집 탭 열기 요청.
    OpenFileFromDiff {
        relative_path: PathBuf,
        line: Option<usize>,
    },
    /// 비교 탭 오류 배너에서 다시 시도 클릭.
    RequestReloadDiff(PathBuf),
    /// 파일 저장 완료 (변경 목록·심볼·매크로 규칙 갱신용, 절대 경로).
    FileSaved(PathBuf),
    /// 활성 파일 버퍼 내용이 편집되거나 자동 리로드됨 (구조 창 디바운스 갱신용).
    ActiveBufferEdited,
    /// 에디터에서 `⌘/Ctrl+클릭` 또는 마우스 가운데 클릭으로 정의로 이동 요청.
    GoToDefinitionRequested { anchor: Option<Point<Pixels>> },
    /// C/C++ 비교 탭 패치가 준비됨 ("바뀐 함수" 계산 요청).
    DiffPatchLoaded {
        relative_path: PathBuf,
        generation: u64,
        changed_ranges: Vec<(u32, u32)>,
    },
    /// 비교 탭 상단 "바뀐 함수" 칩 클릭 → 해당 함수로 이동.
    JumpToSymbolFromDiff(Symbol),
    /// 비교 탭 상단 "바뀐 함수" 칩 우클릭 / 찾기 버튼 → 해당 함수 참조 찾기.
    FindUsagesForSymbol(Symbol),
    /// 비교 탭 또는 편집 탭에서 새 지시 메모 추가.
    AddNote {
        relative_path: PathBuf,
        start_line: u32,
        end_line: u32,
        text: String,
        /// 열린 편집 탭 버퍼 내용(LF). 없으면 워크벤치가 디스크에서 읽는다.
        file_text: Option<String>,
    },
    /// 기존 지시 내용 수정.
    EditNote { id: u64, text: String },
    /// 기존 지시 상태 변경 (확인 완료 등).
    SetNoteStatus { id: u64, status: NoteStatus },
    /// 기존 지시 삭제.
    DeleteNote(u64),
    /// 파일 열기 실패 (예: 솔루션 트리의 아직 생성되지 않은 파일 클릭 시 상태바 안내).
    OpenFileFailed(String),
    /// C/C++ 편집 탭이 새로 열리거나 디스크에서 다시 읽혀 전체 텍스트를 정밀 탐색(clangd)에 동기화해야 함.
    FileBufferSynced { path: PathBuf, text: String },
    /// C/C++ 편집 탭 버퍼가 편집됨 (워크벤치가 300ms 묶어 `Clangd::did_change` 전송).
    FileBufferEdited(PathBuf),
    /// C/C++ 편집 탭이 닫힘 (`Clangd::did_close` 전송용).
    FileClosed(PathBuf),
    /// 못 찾은 생성 헤더 배너에서 `[솔루션 빌드]` 클릭.
    TriggerSolutionBuild,
    /// 못 찾은 생성 헤더 배너에서 `[닫기]` 클릭 (해당 파일·헤더 묶음 다시 띄우지 않음).
    DismissMissingIncludes { key: String, includes: Vec<String> },
}

/// 상태바에 표시할 현재 파일 정보 스냅샷.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ActiveFileStatus {
    pub relative_path: String,
    pub line: usize,
    pub column: usize,
    pub encoding_label: &'static str,
    pub line_ending_label: &'static str,
    pub is_lossy: bool,
    pub dirty: bool,
    pub large_file_degraded: bool,
}

/// 상태바에 표시할 현재 비교 탭 정보 스냅샷.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ActiveDiffStatus {
    pub relative_path: String,
    /// 검토 완료되어 변경 없음 상태일 때는 `None` (상태바에 지난 "수정" 글자가 남지 않게).
    pub status_label: Option<&'static str>,
    pub additions: u32,
    pub deletions: u32,
    pub binary: bool,
    pub encoding_label: Option<&'static str>,
}

/// 상태바에 표시할 활성 탭 상태.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ActiveTabStatus {
    File(ActiveFileStatus),
    Diff(ActiveDiffStatus),
}

/// 빌드 시작 전에 백그라운드로 저장할 수정 파일 작업 스냅샷.
#[derive(Debug, Clone)]
pub struct DirtySaveJob {
    pub path: PathBuf,
    pub content: String,
    pub format: TextFormat,
}

struct OpenTab {
    path: PathBuf,
    name: String,
    relative_path: String,
    /// 프로젝트 기준 상대 경로 (`NoteStore` 키).
    rel_path_buf: PathBuf,
    editor: Entity<EditorState>,
    /// 지시가 달린 줄의 배경 강조·거터 아이콘 컬렉션.
    note_decorations: LineDecorationCollection,
    /// 빌드 오류·경고 줄의 배경 강조·거터 아이콘 컬렉션.
    diag_decorations: LineDecorationCollection,
    /// 이 탭에서 줄 번호를 추적 중인 최근 빌드 진단 목록 (편집·저장 시에도 다음 빌드 전까지 유지).
    tracked_diagnostics: Vec<TrackedDiagnostic>,
    /// 커서 아래 같은 식별자 강조 컬렉션 (`#3C4248`, Visual Assist Dark).
    occurrence_decorations: RangeDecorationCollection,
    /// 직전에 같은 이름 강조를 계산한 단어와 버퍼 길이(변경 없을 때 재검색 생략).
    last_occurrence_key: Option<(String, usize)>,
    /// 함수 구분선(`1px #4D4D4D`)을 그릴 0-based 버퍼 줄 목록 (엔진 `outline`의 함수 정의 시작 줄).
    function_separator_rows: Vec<usize>,
    /// 오른쪽 클릭 메뉴를 띄운 0-based 줄 (선택 영역이 비어 있을 때 대상 줄로 사용).
    last_context_row: Rc<Cell<Option<usize>>>,
    format: TextFormat,
    byte_len: usize,
    dirty: bool,
    externally_changed: bool,
    large_file_degraded: bool,
    saving: bool,
    notice: Option<String>,
    _subscriptions: Vec<Subscription>,
}

/// 비교 탭 줄 아래에 띄우는 새 지시 입력창 상태.
struct DiffNoteComposer {
    display_path: String,
    relative_path: PathBuf,
    anchor: DiffLinePosition,
    start_line: u32,
    end_line: u32,
    input: Entity<TextareaState>,
}

/// 비교 탭 기존 지시 카드의 인라인 수정 상태.
struct DiffNoteEditor {
    note_id: u64,
    input: Entity<TextareaState>,
}

/// 일반 편집 탭에 띄우는 지시 입력 팝업 상태.
struct EditorNotePopup {
    file_path: PathBuf,
    relative_path: PathBuf,
    display_path: String,
    file_name: String,
    start_line: u32,
    end_line: u32,
    input: Entity<TextareaState>,
}

/// 비교 탭 `render_annotation` 클로저가 빌림 없이 읽을 스냅샷 항목.
enum DiffAnnotationEntry {
    Note {
        note: Box<Note>,
        editing_input: Option<Entity<TextareaState>>,
    },
    Composer {
        start_line: u32,
        end_line: u32,
        input: Entity<TextareaState>,
    },
}

/// `@@` 변경 덩어리가 없는 패치의 사유.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HunklessDiffReason {
    /// 공백 무시 / 줄바꿈 무시 설정으로 모든 차이가 숨겨짐.
    WhitespaceOrEolOnly,
    /// 내용 변경 없이 파일 이름만 바뀜.
    RenamedOnly { from: String },
    /// 빈 파일이 새로 추가됨.
    EmptyAdded,
    /// 빈 파일이 삭제됨.
    EmptyDeleted,
    /// 검토 완료 또는 원복으로 기준점과 차이가 없음.
    NoChanges,
}

enum DiffContentState {
    Loading,
    Ready {
        encoding: Encoding,
    },
    Hunkless {
        reason: HunklessDiffReason,
        encoding: Option<Encoding>,
    },
    Binary,
    Error(String),
}

struct DiffTab {
    /// 엔진 `file_patch` 호출에 그대로 넘길 프로젝트 기준 상대 경로.
    relative_path: PathBuf,
    /// 구분자를 `/`로 통일한 표시·비교용 상대 경로.
    display_path: String,
    /// 프로젝트 루트와 합친 절대 경로 (탐색기 위치 찾기용).
    abs_path: PathBuf,
    name: String,
    change: FileChange,
    diff_state: Entity<DiffState>,
    content: DiffContentState,
    generation: u64,
    /// 수정 측(새 파일 기준) 바뀐 줄 범위 목록 (`symbols_in_lines` 입력용).
    changed_ranges: Vec<(u32, u32)>,
    /// 바뀐 줄 범위에 걸친 함수·클래스 목록 (비교 탭 상단 "바뀐 함수" 칩).
    changed_symbols: Vec<Symbol>,
    notice: Option<String>,
}

enum WorkspaceTab {
    File(OpenTab),
    Diff(DiffTab),
}

impl WorkspaceTab {
    fn as_file(&self) -> Option<&OpenTab> {
        match self {
            WorkspaceTab::File(t) => Some(t),
            WorkspaceTab::Diff(_) => None,
        }
    }

    fn as_file_mut(&mut self) -> Option<&mut OpenTab> {
        match self {
            WorkspaceTab::File(t) => Some(t),
            WorkspaceTab::Diff(_) => None,
        }
    }

    fn as_diff(&self) -> Option<&DiffTab> {
        match self {
            WorkspaceTab::Diff(t) => Some(t),
            WorkspaceTab::File(_) => None,
        }
    }

    fn as_diff_mut(&mut self) -> Option<&mut DiffTab> {
        match self {
            WorkspaceTab::Diff(t) => Some(t),
            WorkspaceTab::File(_) => None,
        }
    }

    fn focus_handle(&self, cx: &App) -> FocusHandle {
        match self {
            WorkspaceTab::File(t) => t.editor.focus_handle(cx),
            WorkspaceTab::Diff(t) => t.diff_state.focus_handle(cx),
        }
    }
}

/// 중앙 멀티 탭 에디터·비교 화면 독립 엔티티.
pub struct EditorWorkspace {
    /// 열린 탭이 없을 때도 작업 창 단축키가 즉시 동작하도록 유지하는 에디터 영역 포커스 핸들.
    focus_handle: FocusHandle,
    tabs: Vec<WorkspaceTab>,
    active: Option<usize>,
    /// 최근 연 편집 파일 목록(최신이 앞).
    recent_files: Vec<PathBuf>,
    /// 중복 백그라운드 열기를 막기 위한 집합.
    loading: HashSet<PathBuf>,
    /// 파일 로딩이 끝난 직후 이동할 `(1-based 줄, 0-based UTF-8 바이트 열)`.
    pending_locations: HashMap<PathBuf, (usize, u32)>,
    /// 방금 저장한 파일의 시각(자기 저장으로 인한 감시 이벤트 무시).
    recently_saved: HashMap<PathBuf, Instant>,
    /// `⌘/Ctrl+클릭` 누름 좌표(드래그와 단순 클릭을 구분).
    cmd_click_down: Option<Point<Pixels>>,
    /// 마우스 가운데 버튼 클릭 누름 좌표(정의로 이동용, 드래그와 단순 클릭 구분).
    middle_click_down: Option<Point<Pixels>>,
    /// 비교 탭 표시 방식 (기본 좌우 Split, docs/stage2-contract.md 4-2).
    diff_mode: DiffMode,
    /// 공백·줄바꿈 무시 옵션 (워크벤치·변경 도구 창과 동기화).
    diff_options: DiffOptions,
    /// 프로젝트의 모든 지시 메모 목록 (워크벤치 `NoteStore`와 동기화).
    notes: Vec<Note>,
    /// 최근 빌드의 모든 진단 목록 (새 탭을 열 때도 해당 파일의 오류·경고를 즉시 표시).
    build_diagnostics: Vec<BuildDiagnostic>,
    /// 6단계 정밀 탐색(clangd)에서 보고한 파일별 못 찾은 생성 헤더 목록 (정규화 경로 키 → 헤더 이름들).
    missing_includes: HashMap<String, Vec<String>>,
    /// 비교 탭 줄 아래에서 작성 중인 새 지시 입력창.
    diff_composer: Option<DiffNoteComposer>,
    /// 비교 탭 기존 지시 카드의 인라인 수정 상태.
    diff_editing: Option<DiffNoteEditor>,
    /// 일반 편집 탭 위에 떠 있는 지시 입력창.
    editor_popup: Option<EditorNotePopup>,
    /// 직전에 워크벤치로 알린 상태바 스냅샷(변화 없으면 notify 생략).
    last_status: Option<ActiveTabStatus>,
    /// 파일 열기 실패 등 탭 밖에서 띄울 안내.
    banner_error: Option<String>,
}

impl EventEmitter<EditorWorkspaceEvent> for EditorWorkspace {}

impl EditorWorkspace {
    pub fn new(cx: &mut Context<Self>) -> Self {
        Self {
            focus_handle: cx.focus_handle(),
            tabs: Vec::new(),
            active: None,
            recent_files: Vec::new(),
            loading: HashSet::new(),
            pending_locations: HashMap::new(),
            recently_saved: HashMap::new(),
            cmd_click_down: None,
            middle_click_down: None,
            diff_mode: DiffMode::Split,
            diff_options: default_diff_options(),
            notes: Vec::new(),
            build_diagnostics: Vec::new(),
            missing_includes: HashMap::new(),
            diff_composer: None,
            diff_editing: None,
            editor_popup: None,
            last_status: None,
            banner_error: None,
        }
    }

    /// 현재 활성 탭의 파일 절대 경로 (삭제된 비교 탭이면 `None`).
    pub fn active_path(&self) -> Option<&Path> {
        match self.active.and_then(|ix| self.tabs.get(ix)) {
            Some(WorkspaceTab::File(t)) => Some(t.path.as_path()),
            Some(WorkspaceTab::Diff(t)) if t.change.status != ChangeStatus::Deleted => {
                Some(t.abs_path.as_path())
            }
            _ => None,
        }
    }

    /// 현재 활성 탭이 비교 탭이면 프로젝트 기준 상대 경로를 돌려준다.
    pub fn active_diff_relative_path(&self) -> Option<&Path> {
        self.active
            .and_then(|ix| self.tabs.get(ix))
            .and_then(WorkspaceTab::as_diff)
            .map(|t| t.relative_path.as_path())
    }

    /// 현재 활성 탭(편집 탭 또는 삭제되지 않은 비교 탭)의 프로젝트 기준 상대 경로.
    pub fn active_relative_path(&self) -> Option<PathBuf> {
        match self.active.and_then(|ix| self.tabs.get(ix)) {
            Some(WorkspaceTab::File(t)) => Some(t.rel_path_buf.clone()),
            Some(WorkspaceTab::Diff(t)) if t.change.status != ChangeStatus::Deleted => {
                Some(t.relative_path.clone())
            }
            _ => None,
        }
    }

    /// 현재 활성 탭(편집 탭 또는 비교 탭)의 탐색 위치(`NavLocation`)를 돌려준다 (뒤로/앞으로 기록용).
    pub fn active_nav_location(&self, cx: &App) -> Option<NavLocation> {
        match self.active.and_then(|ix| self.tabs.get(ix))? {
            WorkspaceTab::File(tab) => {
                let state = tab.editor.read(cx);
                let pt = state.text().offset_to_point(state.cursor());
                Some(NavLocation::file(
                    tab.path.clone(),
                    (pt.row as u32).saturating_add(1),
                    pt.column as u32,
                ))
            }
            WorkspaceTab::Diff(tab) => Some(NavLocation::diff(tab.relative_path.clone())),
        }
    }

    /// 현재 활성 편집 탭의 커서 위치만 돌려준다 (비교 탭이면 `None`).
    pub fn active_cursor_location(&self, cx: &App) -> Option<NavLocation> {
        let tab = self
            .active
            .and_then(|ix| self.tabs.get(ix))
            .and_then(WorkspaceTab::as_file)?;
        let state = tab.editor.read(cx);
        let pt = state.text().offset_to_point(state.cursor());
        Some(NavLocation::file(
            tab.path.clone(),
            (pt.row as u32).saturating_add(1),
            pt.column as u32,
        ))
    }

    /// 현재 활성 편집 탭의 경로·파일명·커서 줄만 본문 복사 없이 읽는다.
    pub fn active_file_meta(&self, cx: &App) -> Option<ActiveFileMeta> {
        let tab = self
            .active
            .and_then(|ix| self.tabs.get(ix))
            .and_then(WorkspaceTab::as_file)?;
        let state = tab.editor.read(cx);
        let pt = state.text().offset_to_point(state.cursor());
        Some(ActiveFileMeta {
            abs_path: tab.path.clone(),
            file_name: tab.name.clone(),
            line: (pt.row as u32).saturating_add(1),
        })
    }

    /// 현재 활성 편집 탭의 커서 화면 좌표만 본문 복사 없이 돌려준다.
    pub fn active_caret_anchor(&self, cx: &App) -> Option<Point<Pixels>> {
        let tab = self
            .active
            .and_then(|ix| self.tabs.get(ix))
            .and_then(WorkspaceTab::as_file)?;
        tab.editor
            .read(cx)
            .prepaint_caret_geometry()
            .map(|g| g.cursor_bounds().origin)
    }

    /// 이미 열려 있는 비교 탭을 찾아 활성화한다. 열려 있지 않으면 `false`.
    pub fn activate_diff_tab(
        &mut self,
        relative_path: &Path,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let key = normalize_rel_path(relative_path);
        let Some(ix) = self
            .tabs
            .iter()
            .position(|t| t.as_diff().is_some_and(|d| d.display_path == key))
        else {
            return false;
        };
        self.activate_tab(ix, window, cx);
        true
    }

    /// 현재 활성 편집 탭의 커서·텍스트·화면 좌표 스냅샷을 돌려준다 (4단계 탐색용).
    pub fn active_file_context(&self, cx: &App) -> Option<ActiveFileContext> {
        let tab = self
            .active
            .and_then(|ix| self.tabs.get(ix))
            .and_then(WorkspaceTab::as_file)?;
        let state = tab.editor.read(cx);
        let pt = state.text().offset_to_point(state.cursor());
        let caret_anchor = state
            .prepaint_caret_geometry()
            .map(|g| g.cursor_bounds().origin);
        Some(ActiveFileContext {
            abs_path: tab.path.clone(),
            relative_path: tab.rel_path_buf.clone(),
            file_name: tab.name.clone(),
            text: state.value().to_string(),
            line: (pt.row as u32).saturating_add(1),
            col: pt.column as u32,
            caret_anchor,
        })
    }

    /// 현재 활성 탭이 삭제되지 않은 비교 탭이면 `(절대 경로, 상대 경로, 파일명)`을 돌려준다.
    pub fn active_diff_file_info(&self) -> Option<(PathBuf, PathBuf, String)> {
        let tab = self
            .active
            .and_then(|ix| self.tabs.get(ix))
            .and_then(WorkspaceTab::as_diff)?;
        if tab.change.status == ChangeStatus::Deleted {
            return None;
        }
        Some((
            tab.abs_path.clone(),
            tab.relative_path.clone(),
            tab.name.clone(),
        ))
    }

    /// 열려 있는 C/C++ 비교 탭 중 바뀐 줄 범위가 있는 목록을 돌려준다 (심볼 색인 완료 후 재계산용).
    pub fn open_diff_changed_targets(&self) -> Vec<DiffChangedTarget> {
        self.tabs
            .iter()
            .filter_map(WorkspaceTab::as_diff)
            .filter(|t| {
                t.change.status != ChangeStatus::Deleted
                    && symbols::is_cpp_file(&t.relative_path)
                    && !t.changed_ranges.is_empty()
            })
            .map(|t| DiffChangedTarget {
                relative_path: t.relative_path.clone(),
                generation: t.generation,
                changed_ranges: t.changed_ranges.clone(),
            })
            .collect()
    }

    /// 백그라운드에서 계산한 비교 탭의 "바뀐 함수" 목록을 반영한다.
    pub fn set_diff_changed_symbols(
        &mut self,
        relative_path: &Path,
        generation: u64,
        changed_symbols: Vec<Symbol>,
        cx: &mut Context<Self>,
    ) {
        let key = normalize_rel_path(relative_path);
        if let Some(tab) = self
            .tabs
            .iter_mut()
            .filter_map(WorkspaceTab::as_diff_mut)
            .find(|t| t.display_path == key && t.generation == generation)
        {
            tab.changed_symbols = changed_symbols;
            cx.notify();
        }
    }

    /// 최근 연 파일 목록(최신순).
    pub fn recent_files(&self) -> &[PathBuf] {
        &self.recent_files
    }

    /// 현재 열린 에디터나 지시 입력창이 한글 등 IME 조합 중인지 확인한다 (단독 Shift 두 번 오작동 방지).
    pub fn is_composing(&self, cx: &App) -> bool {
        self.diff_composer
            .as_ref()
            .is_some_and(|c| c.input.read(cx).is_composing())
            || self
                .diff_editing
                .as_ref()
                .is_some_and(|e| e.input.read(cx).is_composing())
            || self
                .editor_popup
                .as_ref()
                .is_some_and(|p| p.input.read(cx).is_composing())
            || self
                .active
                .and_then(|ix| self.tabs.get(ix))
                .and_then(WorkspaceTab::as_file)
                .is_some_and(|t| t.editor.read(cx).is_composing())
    }

    /// 열린 지시 입력창(비교 탭 인라인 입력·수정, 편집 탭 팝업)을 닫는다 (`Esc` 처리).
    pub fn dismiss_note_composer(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let dismissed = self.diff_composer.take().is_some()
            | self.diff_editing.take().is_some()
            | self.editor_popup.take().is_some();
        if dismissed {
            if let Some(handle) = self.active_focus_handle(cx) {
                window.focus(&handle, cx);
            }
            cx.notify();
        }
        dismissed
    }

    /// 워크벤치 `NoteStore`가 바뀌었을 때 모든 열린 편집 탭 거터·줄 강조와 비교 탭 메모를 갱신한다.
    pub fn set_notes(&mut self, notes: Vec<Note>, cx: &mut Context<Self>) {
        if let Some(edit) = &self.diff_editing
            && !notes.iter().any(|n| n.id == edit.note_id)
        {
            self.diff_editing = None;
        }
        self.notes = notes;
        for tab in self.tabs.iter().filter_map(WorkspaceTab::as_file) {
            refresh_file_tab_decorations(&self.notes, tab, cx);
        }
        cx.notify();
    }

    /// 빌드 진단 목록을 갱신해 모든 열린 편집 탭에 거터 아이콘·물결 밑줄·마우스 올림 메시지를 반영한다.
    /// 다음 빌드가 시작돼 새로 덮어쓰기 전까지 편집·저장을 해도 표시가 유지된다.
    pub fn set_build_diagnostics(
        &mut self,
        diagnostics: Vec<BuildDiagnostic>,
        cx: &mut Context<Self>,
    ) {
        self.build_diagnostics = diagnostics;
        for tab in self.tabs.iter_mut().filter_map(WorkspaceTab::as_file_mut) {
            tab.tracked_diagnostics =
                tracked_for_file(&self.build_diagnostics, &tab.relative_path, &tab.path);
            refresh_file_tab_build_diagnostics(tab, cx);
        }
        cx.notify();
    }

    /// 열린 편집 탭에 해당 상대 경로의 파일이 있으면 현재 버퍼 내용(LF)을 돌려준다.
    pub fn open_buffer_text(&self, relative_path: &Path, cx: &App) -> Option<String> {
        let target = normalize_rel_path(relative_path);
        self.tabs
            .iter()
            .filter_map(WorkspaceTab::as_file)
            .find(|t| t.relative_path == target)
            .map(|t| t.editor.read(cx).value().to_string())
    }

    /// 현재 활성 탭(에디터 또는 비교 화면)의 포커스 핸들을 돌려준다 (`Esc` 복귀 시 사용).
    /// 열린 탭이 없으면 에디터 영역 자체 핸들을 돌려줘 작업 창 단축키가 끊기지 않게 한다.
    pub fn active_focus_handle(&self, cx: &App) -> Option<FocusHandle> {
        Some(
            self.active
                .and_then(|ix| self.tabs.get(ix))
                .map(|t| t.focus_handle(cx))
                .unwrap_or_else(|| self.focus_handle.clone()),
        )
    }

    /// 열린 편집 탭의 함수 구분선(`1px #4D4D4D`) 0-based 줄 목록을 갱신한다.
    pub fn set_function_separator_rows(
        &mut self,
        abs_path: &Path,
        rows: Vec<usize>,
        cx: &mut Context<Self>,
    ) {
        if let Some(tab) = self
            .tabs
            .iter_mut()
            .filter_map(WorkspaceTab::as_file_mut)
            .find(|t| t.path == abs_path)
            && tab.function_separator_rows != rows
        {
            tab.function_separator_rows = rows;
            cx.notify();
        }
    }

    /// 상태바에 표시할 현재 활성 탭 상태를 계산한다.
    pub fn active_status(&self, cx: &App) -> Option<ActiveTabStatus> {
        match self.active.and_then(|ix| self.tabs.get(ix))? {
            WorkspaceTab::File(tab) => {
                let pos = tab.editor.read(cx).cursor_position();
                Some(ActiveTabStatus::File(ActiveFileStatus {
                    relative_path: tab.relative_path.clone(),
                    line: (pos.line as usize) + 1,
                    column: (pos.character as usize) + 1,
                    encoding_label: tab.format.encoding().label(),
                    line_ending_label: tab.format.line_ending().label(),
                    is_lossy: tab.format.is_lossy(),
                    dirty: tab.dirty,
                    large_file_degraded: tab.large_file_degraded,
                }))
            }
            WorkspaceTab::Diff(tab) => {
                let is_no_changes = matches!(
                    tab.content,
                    DiffContentState::Hunkless {
                        reason: HunklessDiffReason::NoChanges,
                        ..
                    }
                );
                let encoding_label = match &tab.content {
                    DiffContentState::Ready { encoding } => Some(encoding.label()),
                    DiffContentState::Hunkless { encoding, .. } => encoding.map(Encoding::label),
                    _ => None,
                };
                Some(ActiveTabStatus::Diff(ActiveDiffStatus {
                    relative_path: tab.display_path.clone(),
                    status_label: (!is_no_changes).then(|| tab.change.status.label()),
                    additions: tab.change.additions,
                    deletions: tab.change.deletions,
                    binary: tab.change.binary,
                    encoding_label,
                }))
            }
        }
    }

    /// 워크벤치에서 비교 옵션이 바뀌었을 때 상단 토글 표시를 맞춘다.
    pub fn set_diff_options(&mut self, options: DiffOptions, cx: &mut Context<Self>) {
        if self.diff_options != options {
            self.diff_options = options;
            cx.notify();
        }
    }

    /// 정밀 탐색(clangd)에서 보고한 파일별 못 찾은 헤더 배너 맵을 갱신한다.
    pub fn set_missing_includes(
        &mut self,
        map: HashMap<String, Vec<String>>,
        cx: &mut Context<Self>,
    ) {
        if self.missing_includes != map {
            self.missing_includes = map;
            cx.notify();
        }
    }

    /// 현재 열려 있는 모든 C/C++ 편집 탭의 `(절대 경로, 현재 버퍼 텍스트)` 목록을 돌려준다.
    pub fn open_cpp_tab_buffers(&self, cx: &App) -> Vec<(PathBuf, String)> {
        self.tabs
            .iter()
            .filter_map(WorkspaceTab::as_file)
            .filter(|t| symbols::is_cpp_file(&t.path))
            .map(|t| (t.path.clone(), t.editor.read(cx).value().to_string()))
            .collect()
    }

    /// 지정 경로 편집 탭의 현재 버퍼 텍스트를 돌려준다 (`Clangd::did_change` 300ms 디바운스 전송용).
    pub fn file_tab_text(&self, target_path: &Path, cx: &App) -> Option<String> {
        let target_key = normalize_clangd_path_key(target_path);
        self.tabs
            .iter()
            .filter_map(WorkspaceTab::as_file)
            .find(|t| {
                normalize_clangd_path_key(&t.path) == target_key
                    || normalize_clangd_path_key(&t.rel_path_buf) == target_key
            })
            .map(|t| t.editor.read(cx).value().to_string())
    }

    /// 프로젝트를 새로 열었을 때 기존 탭과 최근 기록을 비운다.
    pub fn reset_for_project(&mut self, cx: &mut Context<Self>) {
        self.tabs.clear();
        self.active = None;
        self.recent_files.clear();
        self.loading.clear();
        self.pending_locations.clear();
        self.recently_saved.clear();
        self.cmd_click_down = None;
        self.middle_click_down = None;
        self.notes.clear();
        self.build_diagnostics.clear();
        self.missing_includes.clear();
        self.diff_composer = None;
        self.diff_editing = None;
        self.editor_popup = None;
        self.banner_error = None;
        self.emit_status_if_changed(cx);
        cx.notify();
    }

    /// 파일을 연다. 이미 탭에 있으면 활성화하고, `line`(1-based)이 주어지면 그 줄로 커서와 스크롤을 이동한다.
    pub fn open_file_at_line(
        &mut self,
        path: PathBuf,
        project_root: Option<PathBuf>,
        line: Option<usize>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.open_file_at_location(path, project_root, line.map(|l| (l, 0)), window, cx);
    }

    /// 파일을 열고 지정한 `(1-based 줄, 0-based UTF-8 바이트 열)` 위치로 커서와 스크롤을 이동한다.
    pub fn open_file_at_location(
        &mut self,
        path: PathBuf,
        project_root: Option<PathBuf>,
        target: Option<(usize, u32)>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.banner_error = None;
        if let Some(ix) = self
            .tabs
            .iter()
            .position(|t| t.as_file().is_some_and(|f| f.path == path))
        {
            self.editor_popup = None;
            self.activate_tab(ix, window, cx);
            if let Some((target_line, target_col)) = target
                && let Some(tab) = self.tabs[ix].as_file()
            {
                let editor = tab.editor.clone();
                jump_to_location(&editor, target_line, target_col, false, window, cx);
                self.emit_status_if_changed(cx);
            }
            return;
        }

        if let Some(loc) = target {
            self.pending_locations.insert(path.clone(), loc);
        }
        if !self.loading.insert(path.clone()) {
            return;
        }

        let started = Instant::now();
        let path_for_bg = path.clone();
        cx.spawn_in(window, async move |this, cx| {
            let loaded = cx
                .background_executor()
                .spawn(async move {
                    let meta_len = std::fs::metadata(&path_for_bg)
                        .map(|m| m.len() as usize)
                        .unwrap_or(0);
                    let decoded = text::load(&path_for_bg);
                    (decoded, meta_len, started.elapsed())
                })
                .await;

            let _ = this.update_in(cx, |workspace, window, cx| {
                workspace.loading.remove(&path);
                let target_loc = workspace.pending_locations.remove(&path);
                let (decoded_res, meta_len, read_took) = loaded;
                match decoded_res {
                    Ok(decoded) => {
                        if decoded.text.contains('\0') {
                            workspace.banner_error = Some(format!(
                                "바이너리 파일은 열 수 없어요: {}",
                                file_display_name(&path)
                            ));
                            cx.notify();
                            return;
                        }
                        let byte_len = meta_len.max(decoded.text.len());
                        workspace.finish_open_tab(
                            path,
                            project_root.as_deref(),
                            decoded.text,
                            decoded.format,
                            byte_len,
                            read_took,
                            target_loc,
                            window,
                            cx,
                        );
                    }
                    Err(e) => {
                        let msg = if e.kind() == std::io::ErrorKind::NotFound {
                            format!("파일이 없어요: {}", file_display_name(&path))
                        } else {
                            format!("{} 열기 실패: {e}", file_display_name(&path))
                        };
                        workspace.banner_error = Some(msg.clone());
                        cx.emit(EditorWorkspaceEvent::OpenFileFailed(msg));
                        cx.notify();
                    }
                }
            });
        })
        .detach();
    }

    /// 비교 탭을 열거나 이미 열린 비교 탭을 활성화하고, 새 패치 세대 번호를 돌려준다.
    pub fn open_diff_tab(
        &mut self,
        change: FileChange,
        project_root: Option<&Path>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> u64 {
        self.banner_error = None;
        let display_path = normalize_rel_path(&change.path);
        if let Some(ix) = self
            .tabs
            .iter()
            .position(|t| t.as_diff().is_some_and(|d| d.display_path == display_path))
        {
            let generation = if let Some(tab) = self.tabs[ix].as_diff_mut() {
                tab.change = change;
                tab.notice = None;
                tab.generation = tab.generation.wrapping_add(1);
                if matches!(tab.content, DiffContentState::Error(_)) {
                    tab.content = DiffContentState::Loading;
                }
                tab.generation
            } else {
                0
            };
            self.activate_tab(ix, window, cx);
            return generation;
        }

        let abs_path = match project_root {
            Some(root) => root.join(&change.path),
            None => change.path.clone(),
        };
        let mode = self.diff_mode;
        let diff_state = cx.new(|cx| DiffState::new(Vec::new(), cx).with_mode(mode));
        let content = if change.binary {
            DiffContentState::Binary
        } else {
            DiffContentState::Loading
        };
        let generation = 1;
        let tab = DiffTab {
            name: file_display_name(&change.path),
            relative_path: change.path.clone(),
            display_path,
            abs_path,
            change,
            diff_state,
            content,
            generation,
            changed_ranges: Vec::new(),
            changed_symbols: Vec::new(),
            notice: None,
        };
        self.tabs.push(WorkspaceTab::Diff(tab));
        let ix = self.tabs.len() - 1;
        self.activate_tab(ix, window, cx);
        generation
    }

    /// 백그라운드에서 불러온 파일 패치를 해당 비교 탭에 반영한다.
    pub fn apply_diff_patch(
        &mut self,
        relative_path: &Path,
        generation: u64,
        result: Result<FilePatch, String>,
        cx: &mut Context<Self>,
    ) {
        let key = normalize_rel_path(relative_path);
        let mut emit_loaded: Option<DiffChangedTarget> = None;
        {
            let Some(tab) = self
                .tabs
                .iter_mut()
                .filter_map(WorkspaceTab::as_diff_mut)
                .find(|t| t.display_path == key)
            else {
                return;
            };
            if tab.generation != generation {
                return;
            }

            let diff_options = self.diff_options;
            tab.changed_ranges.clear();
            tab.changed_symbols.clear();
            match result {
                Ok(file_patch) => {
                    if file_patch.binary {
                        tab.diff_state
                            .update(cx, |s, cx| s.set_files(Vec::new(), cx));
                        tab.content = DiffContentState::Binary;
                    } else if !patch_has_hunks(&file_patch.patch) {
                        tab.diff_state
                            .update(cx, |s, cx| s.set_files(Vec::new(), cx));
                        let reason = classify_hunkless_patch(
                            tab.change.status,
                            tab.change.old_path.as_deref(),
                            diff_options,
                        );
                        tab.content = DiffContentState::Hunkless {
                            reason,
                            encoding: Some(file_patch.encoding),
                        };
                    } else {
                        match parse_diff_files(&file_patch.patch, &tab.relative_path) {
                            Ok(files) if files.is_empty() => {
                                tab.diff_state
                                    .update(cx, |s, cx| s.set_files(Vec::new(), cx));
                                let reason = classify_hunkless_patch(
                                    tab.change.status,
                                    tab.change.old_path.as_deref(),
                                    diff_options,
                                );
                                tab.content = DiffContentState::Hunkless {
                                    reason,
                                    encoding: Some(file_patch.encoding),
                                };
                            }
                            Ok(files) if files.iter().all(DiffFile::is_binary) => {
                                tab.diff_state
                                    .update(cx, |s, cx| s.set_files(Vec::new(), cx));
                                tab.content = DiffContentState::Binary;
                            }
                            Ok(files) => {
                                tab.diff_state.update(cx, |s, cx| s.set_files(files, cx));
                                tab.content = DiffContentState::Ready {
                                    encoding: file_patch.encoding,
                                };
                                if tab.change.status != ChangeStatus::Deleted
                                    && symbols::is_cpp_file(&tab.relative_path)
                                {
                                    let ranges = extract_changed_line_ranges(&file_patch.patch);
                                    if !ranges.is_empty() {
                                        tab.changed_ranges = ranges.clone();
                                        emit_loaded = Some(DiffChangedTarget {
                                            relative_path: tab.relative_path.clone(),
                                            generation,
                                            changed_ranges: ranges,
                                        });
                                    }
                                }
                            }
                            Err(err) => {
                                tab.diff_state
                                    .update(cx, |s, cx| s.set_files(Vec::new(), cx));
                                tab.content = DiffContentState::Error(err);
                            }
                        }
                    }
                }
                Err(err) => {
                    tab.content = DiffContentState::Error(err);
                }
            }
        }
        if let Some(target) = emit_loaded {
            cx.emit(EditorWorkspaceEvent::DiffPatchLoaded {
                relative_path: target.relative_path,
                generation: target.generation,
                changed_ranges: target.changed_ranges,
            });
        }
        self.emit_status_if_changed(cx);
        cx.notify();
    }

    /// 새 `ChangeSet`에 맞춰 열려 있는 모든 비교 탭의 메타데이터를 갱신하고,
    /// 다시 패치를 받아 와야 할 `(상대 경로, 세대 번호)` 목록을 돌려준다.
    pub fn prepare_refresh_open_diffs(
        &mut self,
        changeset: &ChangeSet,
        cx: &mut Context<Self>,
    ) -> Vec<(PathBuf, u64)> {
        let mut to_reload = Vec::new();
        for tab in self.tabs.iter_mut().filter_map(WorkspaceTab::as_diff_mut) {
            let found = changeset
                .files
                .iter()
                .find(|c| normalize_rel_path(&c.path) == tab.display_path);
            tab.generation = tab.generation.wrapping_add(1);
            if let Some(change) = found {
                tab.change = change.clone();
                if change.binary {
                    tab.diff_state
                        .update(cx, |s, cx| s.set_files(Vec::new(), cx));
                    tab.content = DiffContentState::Binary;
                } else {
                    to_reload.push((change.path.clone(), tab.generation));
                }
            } else {
                tab.change.additions = 0;
                tab.change.deletions = 0;
                tab.change.binary = false;
                tab.changed_ranges.clear();
                tab.changed_symbols.clear();
                tab.diff_state
                    .update(cx, |s, cx| s.set_files(Vec::new(), cx));
                tab.content = DiffContentState::Hunkless {
                    reason: HunklessDiffReason::NoChanges,
                    encoding: None,
                };
            }
        }
        self.emit_status_if_changed(cx);
        cx.notify();
        to_reload
    }

    /// "검토 완료" 뒤 열려 있는 비교 탭을 모두 변경 없음 상태로 정리한다.
    pub fn mark_all_diffs_reviewed(&mut self, cx: &mut Context<Self>) {
        let mut changed = false;
        for tab in self.tabs.iter_mut().filter_map(WorkspaceTab::as_diff_mut) {
            tab.generation = tab.generation.wrapping_add(1);
            tab.change.additions = 0;
            tab.change.deletions = 0;
            tab.change.binary = false;
            tab.changed_ranges.clear();
            tab.changed_symbols.clear();
            tab.notice = None;
            tab.diff_state
                .update(cx, |s, cx| s.set_files(Vec::new(), cx));
            tab.content = DiffContentState::Hunkless {
                reason: HunklessDiffReason::NoChanges,
                encoding: None,
            };
            changed = true;
        }
        if changed {
            self.emit_status_if_changed(cx);
            cx.notify();
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn finish_open_tab(
        &mut self,
        path: PathBuf,
        project_root: Option<&Path>,
        content: String,
        format: TextFormat,
        byte_len: usize,
        read_took: Duration,
        target_loc: Option<(usize, u32)>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(ix) = self
            .tabs
            .iter()
            .position(|t| t.as_file().is_some_and(|f| f.path == path))
        {
            self.activate_tab(ix, window, cx);
            if let Some((line, col)) = target_loc
                && let Some(tab) = self.tabs[ix].as_file()
            {
                let editor = tab.editor.clone();
                jump_to_location(&editor, line, col, false, window, cx);
            }
            return;
        }

        let built = Instant::now();
        let is_large = byte_len >= LARGE_FILE_BYTES;
        let is_cpp = symbols::is_cpp_file(&path);
        let lang = if is_large {
            "text"
        } else {
            language_for_path(&path)
        };
        let include_groups = if !is_large && is_cpp {
            editor_folding::find_include_groups(&content)
        } else {
            Vec::new()
        };
        let content_for_sync = is_cpp.then(|| content.clone());
        let editor = build_configured_editor(
            lang,
            !is_large,
            content,
            &include_groups,
            target_loc.map(|(line, _)| line.saturating_sub(1)),
            window,
            cx,
        );
        let state_took = built.elapsed();

        let rel = relative_display(&path, project_root);
        let rel_path_buf = project_root
            .and_then(|root| path.strip_prefix(root).ok().map(Path::to_path_buf))
            .unwrap_or_else(|| PathBuf::from(&rel));
        let rel_for_log = rel.clone();
        let read_ms = read_took.as_secs_f64() * 1000.0;
        let state_ms = state_took.as_secs_f64() * 1000.0;
        let kb = byte_len / 1024;
        window.on_next_frame(move |window, _| {
            window.on_next_frame(move |_, _| {
                let first_frame_ms = built.elapsed().as_secs_f64() * 1000.0;
                eprintln!(
                    "[ide] 파일 열기: {rel_for_log} ({kb} KB · 읽기 {read_ms:.1}ms · 상태 {state_ms:.1}ms · 첫 화면 {first_frame_ms:.1}ms{})",
                    if is_large { " · 큰 파일 간소화" } else { "" }
                );
            });
        });

        let provider = NoteLineDecorations::from_notes(&self.notes, &rel);
        let tracked_diagnostics = tracked_for_file(&self.build_diagnostics, &rel, &path);
        let diag_provider = BuildDiagLineDecorations::from_tracked(&tracked_diagnostics);
        let diag_empty = diag_provider.is_empty();
        let (note_decorations, diag_decorations, occurrence_decorations) =
            editor.update(cx, |state, cx| {
                let notes_col = state.create_line_decorations_collection(Rc::new(provider), cx);
                let diag_col = state.create_line_decorations_collection(Rc::new(diag_provider), cx);
                let occ_col = state.create_range_decorations_collection(Vec::new(), cx);
                if !tracked_diagnostics.is_empty() {
                    let rope = state.text().clone();
                    let gpui_diags = build_gpui_diagnostics(&tracked_diagnostics, &rope);
                    if let Some(set) = state.diagnostics_mut() {
                        set.reset(&rope);
                        set.extend(gpui_diags);
                    }
                }
                (notes_col, diag_col, occ_col)
            });
        if NoteLineDecorations::from_notes(&self.notes, &rel).is_empty() {
            note_decorations.clear(cx);
        }
        if diag_empty {
            diag_decorations.clear(cx);
        }

        let subscriptions = self.bind_editor_subscriptions(&path, &editor, cx);
        let tab = OpenTab {
            name: file_display_name(&path),
            relative_path: rel,
            rel_path_buf,
            path: path.clone(),
            editor: editor.clone(),
            note_decorations,
            diag_decorations,
            tracked_diagnostics,
            occurrence_decorations,
            last_occurrence_key: None,
            function_separator_rows: Vec::new(),
            last_context_row: Rc::new(Cell::new(None)),
            format,
            byte_len,
            dirty: false,
            externally_changed: false,
            large_file_degraded: is_large,
            saving: false,
            notice: None,
            _subscriptions: subscriptions,
        };

        self.tabs.push(WorkspaceTab::File(tab));
        let ix = self.tabs.len() - 1;
        let path_for_sync = path.clone();
        self.record_recent(path);
        self.activate_tab(ix, window, cx);
        if let Some((line, col)) = target_loc {
            jump_to_location(&editor, line, col, true, window, cx);
            self.emit_status_if_changed(cx);
        }
        self.refresh_active_occurrences(cx);
        if let Some(text) = content_for_sync {
            cx.emit(EditorWorkspaceEvent::FileBufferSynced {
                path: path_for_sync,
                text,
            });
        }
    }

    fn bind_editor_subscriptions(
        &self,
        path: &Path,
        editor: &Entity<EditorState>,
        cx: &mut Context<Self>,
    ) -> Vec<Subscription> {
        let path_for_change = path.to_path_buf();
        let sub_change = cx.subscribe(editor, move |this, _, event: &InputEvent, cx| {
            if matches!(event, InputEvent::Change) {
                let is_active = this
                    .active
                    .and_then(|ix| this.tabs.get(ix))
                    .and_then(WorkspaceTab::as_file)
                    .is_some_and(|t| t.path == path_for_change);
                if let Some(tab) = this
                    .tabs
                    .iter_mut()
                    .filter_map(WorkspaceTab::as_file_mut)
                    .find(|t| t.path == path_for_change)
                {
                    // 버퍼가 바뀌었으므로 같은 이름 강조 캐시를 비운다.
                    tab.last_occurrence_key = None;
                    if !tab.format.is_lossy() && !tab.dirty {
                        tab.dirty = true;
                        this.emit_status_if_changed(cx);
                        cx.notify();
                    }
                }
                if is_active {
                    this.refresh_active_occurrences(cx);
                    cx.emit(EditorWorkspaceEvent::ActiveBufferEdited);
                }
                if symbols::is_cpp_file(&path_for_change) {
                    cx.emit(EditorWorkspaceEvent::FileBufferEdited(
                        path_for_change.clone(),
                    ));
                }
            }
        });
        let path_for_edits = path.to_path_buf();
        let sub_edits = cx.subscribe(editor, move |this, _, event: &InputEditsEvent, cx| {
            if let Some(tab) = this
                .tabs
                .iter_mut()
                .filter_map(WorkspaceTab::as_file_mut)
                .find(|t| t.path == path_for_edits)
                && !tab.tracked_diagnostics.is_empty()
            {
                shift_tracked_for_edits(&mut tab.tracked_diagnostics, event.edits());
                refresh_file_tab_build_diagnostics(tab, cx);
            }
        });
        let sub_observe = cx.observe(editor, |this, _, cx| {
            this.emit_status_if_changed(cx);
            this.refresh_active_occurrences(cx);
        });
        vec![sub_change, sub_edits, sub_observe]
    }

    /// 현재 활성 편집 탭의 커서 아래 식별자와 같은 단어들을 `#3C4248` 배경으로 강조한다.
    fn refresh_active_occurrences(&mut self, cx: &mut Context<Self>) {
        let Some(ix) = self.active else {
            return;
        };
        let Some(tab) = self.tabs.get_mut(ix).and_then(WorkspaceTab::as_file_mut) else {
            return;
        };
        if tab.large_file_degraded {
            if tab.last_occurrence_key.take().is_some() {
                tab.occurrence_decorations.clear(cx);
            }
            return;
        }
        let state = tab.editor.read(cx);
        let search = state.search_session();
        let search_active = search.is_active() && !search.query.is_empty();
        let search_query = search_active.then(|| (search.query.clone(), search.case_insensitive));
        let sel = state.selected_range();
        let cursor = state.cursor();
        let text = state.value();
        let text_len = text.len();

        // 찾기(⌘F/Ctrl+F)가 열려 있으면 찾은 글자를 `#636668`으로 강조하고, 아니면 커서 아래 같은 이름을 `#3C4248`으로 강조한다.
        if let Some((query, case_insensitive)) = search_query {
            let next_key = Some((format!("search:{case_insensitive}:{query}"), text_len));
            if tab.last_occurrence_key == next_key {
                return;
            }
            tab.last_occurrence_key = next_key;
            let ranges = find_substring_matches(&text, &query, case_insensitive, 500);
            if ranges.is_empty() {
                tab.occurrence_decorations.clear(cx);
            } else {
                let color: Hsla = rgb(EDITOR_SEARCH_MATCH_BG).into();
                let decorations = ranges
                    .into_iter()
                    .map(|r| {
                        RangeDecoration::new(r)
                            .with_style(RangeDecorationStyle::Fill)
                            .with_color(color)
                    })
                    .collect();
                tab.occurrence_decorations.set(decorations, cx);
            }
            return;
        }

        let word_opt = if sel.is_empty() {
            identifier_at_offset(&text, cursor).map(str::to_string)
        } else {
            // 단어 하나만 선택한 경우에도 같은 이름을 강조한다.
            text.get(sel.start..sel.end)
                .filter(|s| is_highlightable_identifier(s))
                .map(str::to_string)
        };

        let next_key = word_opt.as_ref().map(|w| (w.clone(), text_len));
        if tab.last_occurrence_key == next_key {
            return;
        }
        tab.last_occurrence_key = next_key;

        let Some(word) = word_opt else {
            tab.occurrence_decorations.clear(cx);
            return;
        };
        let ranges = find_word_occurrences(&text, &word, 500);
        if ranges.len() < 2 {
            tab.occurrence_decorations.clear(cx);
            return;
        }
        let color: Hsla = rgb(EDITOR_OCCURRENCE_BG).into();
        let decorations = ranges
            .into_iter()
            .map(|r| {
                RangeDecoration::new(r)
                    .with_style(RangeDecorationStyle::Fill)
                    .with_color(color)
            })
            .collect();
        tab.occurrence_decorations.set(decorations, cx);
    }

    fn activate_tab(&mut self, ix: usize, window: &mut Window, cx: &mut Context<Self>) {
        if ix >= self.tabs.len() {
            return;
        }
        if self.active != Some(ix) {
            // 다른 탭으로 옮길 때 이전 탭의 떠 있는 지시 입력·수정 상태가 남지 않게 닫는다.
            self.diff_composer = None;
            self.diff_editing = None;
            self.editor_popup = None;
            self.cmd_click_down = None;
            self.middle_click_down = None;
        }
        self.active = Some(ix);
        if let Some(file_tab) = self.tabs[ix].as_file() {
            let path = file_tab.path.clone();
            self.record_recent(path);
        }
        let handle = self.tabs[ix].focus_handle(cx);
        window.focus(&handle, cx);
        self.refresh_active_occurrences(cx);
        self.emit_status_if_changed(cx);
        cx.notify();
    }

    /// 활성 탭을 닫는다 (`⌥⌘W`·`⌘W` / `Ctrl+Alt+W`). `EditorState`/`DiffState`를 즉시 drop해 메모리를 회수한다.
    pub fn close_active_tab(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(ix) = self.active {
            self.close_tab(ix, window, cx);
        }
    }

    pub fn close_tab(&mut self, ix: usize, window: &mut Window, cx: &mut Context<Self>) {
        if ix >= self.tabs.len() {
            return;
        }
        let closed_active = self.active == Some(ix);
        let removed = self.tabs.remove(ix);
        let closed_cpp_path = match &removed {
            WorkspaceTab::File(tab) if symbols::is_cpp_file(&tab.path) => Some(tab.path.clone()),
            _ => None,
        };
        if closed_active {
            self.diff_composer = None;
            self.diff_editing = None;
            self.editor_popup = None;
        } else {
            match removed {
                WorkspaceTab::File(tab) => {
                    if self
                        .editor_popup
                        .as_ref()
                        .is_some_and(|p| p.file_path == tab.path)
                    {
                        self.editor_popup = None;
                    }
                }
                WorkspaceTab::Diff(tab) => {
                    if self
                        .diff_composer
                        .as_ref()
                        .is_some_and(|c| c.display_path == tab.display_path)
                    {
                        self.diff_composer = None;
                    }
                }
            }
        }
        if self.tabs.is_empty() {
            self.active = None;
            // 마지막 탭을 닫으면 닫힌 에디터가 들고 있던 포커스가 사라지므로,
            // 즉시 에디터 작업 영역(워크벤치 하위)으로 포커스를 돌려 단축키가 바로 먹게 한다.
            window.focus(&self.focus_handle, cx);
        } else {
            let next = match self.active {
                Some(cur) if cur == ix => ix.min(self.tabs.len() - 1),
                Some(cur) if cur > ix => cur - 1,
                Some(cur) => cur.min(self.tabs.len() - 1),
                None => 0,
            };
            self.active = Some(next);
            let handle = self.tabs[next].focus_handle(cx);
            window.focus(&handle, cx);
            self.refresh_active_occurrences(cx);
        }
        self.emit_status_if_changed(cx);
        if let Some(closed_path) = closed_cpp_path {
            cx.emit(EditorWorkspaceEvent::FileClosed(closed_path));
        }
        cx.notify();
    }

    /// 현재 활성 탭을 원래 인코딩과 줄바꿈으로 백그라운드 저장한다 (`⌘S` / `Ctrl+S`).
    pub fn save_active(&mut self, cx: &mut Context<Self>) {
        let Some(ix) = self.active else {
            return;
        };
        let Some(tab) = self.tabs.get_mut(ix).and_then(WorkspaceTab::as_file_mut) else {
            return;
        };
        if tab.saving {
            return;
        }
        if tab.format.is_lossy() {
            tab.notice = Some("깨진 글자가 있는 파일은 원본 보호를 위해 저장할 수 없어요".into());
            cx.notify();
            return;
        }

        let path = tab.path.clone();
        let format = tab.format.clone();
        let content = tab.editor.read(cx).value().to_string();
        tab.saving = true;
        tab.notice = None;
        self.recently_saved.insert(path.clone(), Instant::now());
        cx.notify();

        cx.spawn(async move |this, cx| {
            let path_for_bg = path.clone();
            let result = cx
                .background_executor()
                .spawn(async move { text::save(&path_for_bg, &content, &format) })
                .await;
            let _ = this.update(cx, |workspace, cx| {
                workspace
                    .recently_saved
                    .insert(path.clone(), Instant::now());
                let saved_ok = result.is_ok();
                if let Some(tab) = workspace
                    .tabs
                    .iter_mut()
                    .filter_map(WorkspaceTab::as_file_mut)
                    .find(|t| t.path == path)
                {
                    tab.saving = false;
                    match result {
                        Ok(()) => {
                            tab.dirty = false;
                            tab.externally_changed = false;
                            tab.notice = None;
                        }
                        Err(err) => {
                            tab.notice = Some(err.to_string());
                        }
                    }
                    workspace.emit_status_if_changed(cx);
                    cx.notify();
                }
                if saved_ok {
                    cx.emit(EditorWorkspaceEvent::FileSaved(path));
                }
            });
        })
        .detach();
    }

    /// 저장하지 않은 편집이 있는 열린 파일 탭들의 파일 이름 목록을 탭 순서대로 돌려준다.
    pub fn dirty_file_names(&self) -> Vec<String> {
        self.tabs
            .iter()
            .filter_map(WorkspaceTab::as_file)
            .filter(|t| t.dirty && !t.format.is_lossy())
            .map(|t| t.name.clone())
            .collect()
    }

    /// 빌드 시작 전 자동 저장 대상(수정됐고 손실 없는 열린 편집 탭)의 스냅샷을 모은다.
    pub fn collect_dirty_save_jobs(&mut self, cx: &mut Context<Self>) -> Vec<DirtySaveJob> {
        let mut jobs = Vec::new();
        let now = Instant::now();
        for tab in self.tabs.iter_mut().filter_map(WorkspaceTab::as_file_mut) {
            if !tab.dirty || tab.saving || tab.format.is_lossy() {
                continue;
            }
            let content = tab.editor.read(cx).value().to_string();
            tab.saving = true;
            tab.notice = None;
            self.recently_saved.insert(tab.path.clone(), now);
            jobs.push(DirtySaveJob {
                path: tab.path.clone(),
                content,
                format: tab.format.clone(),
            });
        }
        if !jobs.is_empty() {
            cx.notify();
        }
        jobs
    }

    /// 백그라운드에서 마친 빌드 전 저장 결과를 각 탭에 반영하고 실패 메시지 목록을 돌려준다.
    pub fn finish_dirty_save_jobs(
        &mut self,
        results: Vec<(PathBuf, Result<(), String>)>,
        cx: &mut Context<Self>,
    ) -> Vec<String> {
        let mut errors = Vec::new();
        let mut saved_paths = Vec::new();
        let now = Instant::now();
        for (path, res) in results {
            self.recently_saved.insert(path.clone(), now);
            if let Some(tab) = self
                .tabs
                .iter_mut()
                .filter_map(WorkspaceTab::as_file_mut)
                .find(|t| t.path == path)
            {
                tab.saving = false;
                match res {
                    Ok(()) => {
                        tab.dirty = false;
                        tab.externally_changed = false;
                        tab.notice = None;
                        saved_paths.push(path);
                    }
                    Err(err) => {
                        tab.notice = Some(err.clone());
                        errors.push(format!("{}: {err}", tab.relative_path));
                    }
                }
            } else if let Err(err) = res {
                errors.push(format!("{}: {err}", path.display()));
            }
        }
        self.emit_status_if_changed(cx);
        for path in saved_paths {
            cx.emit(EditorWorkspaceEvent::FileSaved(path));
        }
        cx.notify();
        errors
    }

    /// 외부(LLM 등)에서 파일이 변경됐을 때 처리한다.
    /// 저장 안 한 편집이 없으면 스크롤·커서를 유지한 채 조용히 다시 읽고, 편집 중이면 알림만 띄운다.
    pub fn handle_external_change(
        &mut self,
        changed_path: &Path,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(saved_at) = self.recently_saved.get(changed_path)
            && saved_at.elapsed() < SELF_SAVE_GRACE
        {
            return;
        }
        let Some(tab) = self
            .tabs
            .iter_mut()
            .filter_map(WorkspaceTab::as_file_mut)
            .find(|t| t.path == changed_path)
        else {
            return;
        };
        if tab.dirty {
            if !tab.externally_changed {
                tab.externally_changed = true;
                cx.notify();
            }
            return;
        }
        self.reload_tab(changed_path.to_path_buf(), false, window, cx);
    }

    /// 열린 편집 탭을 디스크에서 다시 읽는다. `force == false`면 읽는 동안 편집이 생겼을 때 덮어쓰지 않는다.
    fn reload_tab(
        &mut self,
        path: PathBuf,
        force: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let started = Instant::now();
        let path_for_bg = path.clone();
        cx.spawn_in(window, async move |this, cx| {
            let loaded = cx
                .background_executor()
                .spawn(async move { text::load(&path_for_bg) })
                .await;
            let _ = this.update_in(cx, |workspace, window, cx| {
                let Some(tab) = workspace
                    .tabs
                    .iter_mut()
                    .filter_map(WorkspaceTab::as_file_mut)
                    .find(|t| t.path == path)
                else {
                    return;
                };
                if !force && tab.dirty {
                    tab.externally_changed = true;
                    cx.notify();
                    return;
                }
                match loaded {
                    Ok(decoded) => {
                        let same_content = tab.editor.read(cx).value().as_str() == decoded.text;
                        let same_format = tab.format.encoding() == decoded.format.encoding()
                            && tab.format.line_ending() == decoded.format.line_ending()
                            && tab.format.is_lossy() == decoded.format.is_lossy();
                        if same_content && same_format {
                            tab.externally_changed = false;
                            cx.notify();
                            return;
                        }

                        let prev_pos = tab.editor.read(cx).cursor_position();
                        let prev_scroll = tab.editor.read(cx).scroll_offset();
                        let was_focused = tab.editor.focus_handle(cx).is_focused(window);

                        let synced_text = symbols::is_cpp_file(&path).then(|| decoded.text.clone());
                        tab.editor.update(cx, |state, cx| {
                            state.set_value(decoded.text, window, cx);
                            if was_focused {
                                state.set_cursor_position(prev_pos, window, cx);
                            }
                            state.set_scroll_offset(prev_scroll, cx);
                        });
                        tab.format = decoded.format;
                        tab.dirty = false;
                        tab.externally_changed = false;
                        tab.notice = None;
                        if !tab.tracked_diagnostics.is_empty() {
                            refresh_file_tab_build_diagnostics(tab, cx);
                        }
                        eprintln!(
                            "[ide] 자동 리로드: {} ({:.1}ms)",
                            tab.relative_path,
                            started.elapsed().as_secs_f64() * 1000.0
                        );
                        workspace.emit_status_if_changed(cx);
                        if workspace.active_path() == Some(path.as_path()) {
                            cx.emit(EditorWorkspaceEvent::ActiveBufferEdited);
                        }
                        if let Some(text) = synced_text {
                            cx.emit(EditorWorkspaceEvent::FileBufferSynced {
                                path: path.clone(),
                                text,
                            });
                        }
                        cx.notify();
                    }
                    Err(e) => {
                        tab.notice = Some(format!("다시 불러오기 실패: {e}"));
                        cx.notify();
                    }
                }
            });
        })
        .detach();
    }

    /// 큰 파일에서 사용자가 직접 구문 강조·접기를 켤 때 호출.
    fn enable_highlighting_on_active(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(ix) = self.active else {
            return;
        };
        let Some(tab) = self.tabs.get(ix).and_then(WorkspaceTab::as_file) else {
            return;
        };
        if !tab.large_file_degraded {
            return;
        }
        let path = tab.path.clone();
        let text = tab.editor.read(cx).value().to_string();
        let prev_pos = tab.editor.read(cx).cursor_position();
        let prev_scroll = tab.editor.read(cx).scroll_offset();
        let lang = language_for_path(&path);
        let new_editor = build_configured_editor(lang, true, text, &[], None, window, cx);
        new_editor.update(cx, |state, cx| {
            state.set_cursor_position(prev_pos, window, cx);
            state.set_scroll_offset(prev_scroll, cx);
        });
        let subscriptions = self.bind_editor_subscriptions(&path, &new_editor, cx);
        let (rel_display, tracked_copy) = self
            .tabs
            .get(ix)
            .and_then(WorkspaceTab::as_file)
            .map(|t| (t.relative_path.clone(), t.tracked_diagnostics.clone()))
            .unwrap_or_default();
        let provider = NoteLineDecorations::from_notes(&self.notes, &rel_display);
        let is_empty = provider.is_empty();
        let diag_provider = BuildDiagLineDecorations::from_tracked(&tracked_copy);
        let diag_empty = diag_provider.is_empty();
        let (new_decorations, new_diag_decorations, new_occurrences) =
            new_editor.update(cx, |state, cx| {
                let notes_col = state.create_line_decorations_collection(Rc::new(provider), cx);
                let diag_col = state.create_line_decorations_collection(Rc::new(diag_provider), cx);
                let occ_col = state.create_range_decorations_collection(Vec::new(), cx);
                if !tracked_copy.is_empty() {
                    let rope = state.text().clone();
                    let gpui_diags = build_gpui_diagnostics(&tracked_copy, &rope);
                    if let Some(set) = state.diagnostics_mut() {
                        set.reset(&rope);
                        set.extend(gpui_diags);
                    }
                }
                (notes_col, diag_col, occ_col)
            });
        if is_empty {
            new_decorations.clear(cx);
        }
        if diag_empty {
            new_diag_decorations.clear(cx);
        }
        if let Some(tab) = self.tabs.get_mut(ix).and_then(WorkspaceTab::as_file_mut) {
            tab.editor = new_editor;
            tab.note_decorations = new_decorations;
            tab.diag_decorations = new_diag_decorations;
            tab.occurrence_decorations = new_occurrences;
            tab.last_occurrence_key = None;
            tab.large_file_degraded = false;
            tab._subscriptions = subscriptions;
        }
        self.refresh_active_occurrences(cx);
        self.emit_status_if_changed(cx);
        cx.notify();
    }

    fn set_diff_mode(&mut self, mode: DiffMode, cx: &mut Context<Self>) {
        if self.diff_mode == mode {
            return;
        }
        self.diff_mode = mode;
        for tab in self.tabs.iter().filter_map(WorkspaceTab::as_diff) {
            tab.diff_state.update(cx, |s, cx| s.set_mode(mode, cx));
        }
        cx.notify();
    }

    fn toggle_diff_ignore_whitespace(&mut self, cx: &mut Context<Self>) {
        self.diff_options.ignore_whitespace = !self.diff_options.ignore_whitespace;
        cx.emit(EditorWorkspaceEvent::DiffOptionsChanged(self.diff_options));
        cx.notify();
    }

    fn toggle_diff_ignore_line_endings(&mut self, cx: &mut Context<Self>) {
        self.diff_options.ignore_line_endings = !self.diff_options.ignore_line_endings;
        cx.emit(EditorWorkspaceEvent::DiffOptionsChanged(self.diff_options));
        cx.notify();
    }

    fn handle_diff_line_click(
        &mut self,
        display_path: &str,
        position: &DiffLinePosition,
        cx: &mut Context<Self>,
    ) {
        let Some(tab) = self
            .tabs
            .iter_mut()
            .filter_map(WorkspaceTab::as_diff_mut)
            .find(|t| t.display_path == display_path)
        else {
            return;
        };
        if tab.change.status == ChangeStatus::Deleted {
            tab.notice = Some("삭제된 파일은 편집기로 열 수 없어요.".into());
            cx.notify();
            return;
        }
        let line = resolve_editor_line(tab.diff_state.read(cx).files(), position);
        let relative_path = tab.relative_path.clone();
        cx.emit(EditorWorkspaceEvent::OpenFileFromDiff {
            relative_path,
            line: Some(line),
        });
    }

    /// 단축키(`⇧⌘M`/`Ctrl+Shift+M`)나 오른쪽 클릭 "지시 추가"로 현재 활성 탭에서 지시 입력창을 연다.
    pub fn open_note_composer_on_active(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(ix) = self.active else {
            return;
        };
        match self.tabs.get(ix) {
            Some(WorkspaceTab::File(tab)) => {
                let state = tab.editor.read(cx);
                let sel = state.selected_range();
                let (start_line, end_line) = if sel.start != sel.end {
                    let rope = state.text();
                    selection_line_range(
                        rope.offset_to_position(sel.start),
                        rope.offset_to_position(sel.end),
                    )
                } else if let Some(row) = tab.last_context_row.take() {
                    let line = (row as u32).saturating_add(1);
                    (line, line)
                } else {
                    let line = state.cursor_position().line.saturating_add(1);
                    (line, line)
                };
                let file_path = tab.path.clone();
                let relative_path = tab.rel_path_buf.clone();
                let display_path = tab.relative_path.clone();
                let file_name = tab.name.clone();
                self.open_editor_note_popup(
                    file_path,
                    relative_path,
                    display_path,
                    file_name,
                    start_line,
                    end_line,
                    window,
                    cx,
                );
            }
            Some(WorkspaceTab::Diff(tab)) => {
                let display_path = tab.display_path.clone();
                let range = tab.diff_state.read(cx).selected_lines().or_else(|| {
                    tab.diff_state
                        .read(cx)
                        .files()
                        .first()
                        .and_then(|file| file.source_lines().next())
                        .map(|(pos, _)| {
                            DiffLineRange::new(
                                pos.path().clone(),
                                pos.side(),
                                pos.line(),
                                pos.line(),
                            )
                        })
                });
                if let Some(range) = range {
                    self.open_diff_note_composer(&display_path, &range, window, cx);
                }
            }
            None => {}
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn open_editor_note_popup(
        &mut self,
        file_path: PathBuf,
        relative_path: PathBuf,
        display_path: String,
        file_name: String,
        start_line: u32,
        end_line: u32,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let save_hint = if cfg!(target_os = "macos") {
            "⌘↵ 저장"
        } else {
            "Ctrl+↵ 저장"
        };
        let input = cx.new(|cx| {
            TextareaState::new(window, cx)
                .placeholder(format!("LLM에게 보낼 지시를 입력하세요… ({save_hint})"))
                .soft_wrap(true)
        });
        let handle = input.focus_handle(cx);
        window.focus(&handle, cx);
        self.diff_composer = None;
        self.diff_editing = None;
        self.editor_popup = Some(EditorNotePopup {
            file_path,
            relative_path,
            display_path,
            file_name,
            start_line,
            end_line,
            input,
        });
        cx.notify();
    }

    fn commit_editor_note_popup(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(popup) = self.editor_popup.take() else {
            return;
        };
        let text = popup.input.read(cx).value().trim().to_string();
        if !text.is_empty() {
            let file_text = self
                .tabs
                .iter()
                .filter_map(WorkspaceTab::as_file)
                .find(|t| t.path == popup.file_path)
                .map(|t| t.editor.read(cx).value().to_string());
            cx.emit(EditorWorkspaceEvent::AddNote {
                relative_path: popup.relative_path,
                start_line: popup.start_line,
                end_line: popup.end_line,
                text,
                file_text,
            });
        }
        if let Some(handle) = self.active_focus_handle(cx) {
            window.focus(&handle, cx);
        }
        cx.notify();
    }

    fn open_diff_note_composer(
        &mut self,
        display_path: &str,
        range: &DiffLineRange,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(tab) = self
            .tabs
            .iter_mut()
            .filter_map(WorkspaceTab::as_diff_mut)
            .find(|t| t.display_path == display_path)
        else {
            return;
        };
        if tab.change.status == ChangeStatus::Deleted {
            tab.notice = Some("삭제된 파일에는 지시를 추가할 수 없어요.".into());
            cx.notify();
            return;
        }
        let (start_line, end_line) =
            resolve_diff_range_lines(tab.diff_state.read(cx).files(), range);
        let anchor = DiffLinePosition::new(range.path().clone(), range.end_side(), range.end());
        let relative_path = tab.relative_path.clone();
        let display = tab.display_path.clone();

        let save_hint = if cfg!(target_os = "macos") {
            "⌘↵ 저장"
        } else {
            "Ctrl+↵ 저장"
        };
        let input = cx.new(|cx| {
            TextareaState::new(window, cx)
                .placeholder(format!("LLM에게 보낼 지시를 입력하세요… ({save_hint})"))
                .soft_wrap(true)
        });
        let handle = input.focus_handle(cx);
        window.focus(&handle, cx);
        self.editor_popup = None;
        self.diff_editing = None;
        self.diff_composer = Some(DiffNoteComposer {
            display_path: display,
            relative_path,
            anchor,
            start_line,
            end_line,
            input,
        });
        cx.notify();
    }

    fn commit_diff_note_composer(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(composer) = self.diff_composer.take() else {
            return;
        };
        let text = composer.input.read(cx).value().trim().to_string();
        if !text.is_empty() {
            let file_text = self.open_buffer_text(&composer.relative_path, cx);
            cx.emit(EditorWorkspaceEvent::AddNote {
                relative_path: composer.relative_path,
                start_line: composer.start_line,
                end_line: composer.end_line,
                text,
                file_text,
            });
        }
        if let Some(handle) = self.active_focus_handle(cx) {
            window.focus(&handle, cx);
        }
        cx.notify();
    }

    fn start_diff_note_edit(
        &mut self,
        note_id: u64,
        current_text: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let initial = current_text.to_string();
        let input = cx.new(|cx| {
            TextareaState::new(window, cx)
                .placeholder("지시 내용을 입력하세요…")
                .soft_wrap(true)
                .default_value(initial)
        });
        let handle = input.focus_handle(cx);
        window.focus(&handle, cx);
        self.editor_popup = None;
        self.diff_composer = None;
        self.diff_editing = Some(DiffNoteEditor { note_id, input });
        cx.notify();
    }

    fn commit_diff_note_edit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(edit) = self.diff_editing.take() else {
            return;
        };
        let text = edit.input.read(cx).value().trim().to_string();
        if !text.is_empty() {
            cx.emit(EditorWorkspaceEvent::EditNote {
                id: edit.note_id,
                text,
            });
        }
        if let Some(handle) = self.active_focus_handle(cx) {
            window.focus(&handle, cx);
        }
        cx.notify();
    }

    fn record_recent(&mut self, path: PathBuf) {
        self.recent_files.retain(|p| p != &path);
        self.recent_files.insert(0, path);
        self.recent_files.truncate(MAX_RECENT_FILES);
    }

    fn emit_status_if_changed(&mut self, cx: &mut Context<Self>) {
        let next = self.active_status(cx);
        if next != self.last_status {
            self.last_status = next;
            cx.emit(EditorWorkspaceEvent::StatusChanged);
        }
    }

    fn tab_bar(&self, window_active: bool, cx: &mut Context<Self>) -> impl IntoElement {
        let inactive_tab_fg = Hsla::from(rgb(TEXT)).opacity(TAB_UNSELECTED_ALPHA);
        let active_bg = if window_active {
            TAB_ACTIVE_BG
        } else {
            TAB_INACTIVE_WIN_BG
        };
        let active_border = if window_active {
            TAB_ACTIVE_BORDER
        } else {
            TAB_INACTIVE_WIN_BORDER
        };

        div()
            .id("editor-tab-bar")
            .flex_shrink_0()
            .h(px(TAB_BAR_H))
            .px_2()
            .bg(rgb(ISLAND_BG))
            .border_b_1()
            .border_color(rgb(CANVAS_BG))
            .flex()
            .items_center()
            .gap_1()
            .overflow_x_scroll()
            .children(self.tabs.iter().enumerate().map(|(ix, tab)| {
                let is_active = self.active == Some(ix);
                let (
                    name,
                    rel_tip,
                    is_diff,
                    is_lossy,
                    dirty,
                    externally_changed,
                    icon_name,
                    icon_color,
                ) = match tab {
                    WorkspaceTab::File(t) => {
                        let (icon, color) = file_type_icon(&t.path);
                        (
                            t.name.clone(),
                            t.relative_path.clone(),
                            false,
                            t.format.is_lossy(),
                            t.dirty,
                            t.externally_changed,
                            icon,
                            color,
                        )
                    }
                    WorkspaceTab::Diff(t) => {
                        let (_, color, _) = status_visual(t.change.status);
                        (
                            t.name.clone(),
                            format!("비교 · {}", t.display_path),
                            true,
                            false,
                            false,
                            false,
                            IconName::FileDiff,
                            color,
                        )
                    }
                };
                div()
                    .id(("editor-tab", ix))
                    .flex_shrink_0()
                    .h(px(TAB_ITEM_H))
                    .px_2()
                    .rounded(px(4.))
                    .border_1()
                    .flex()
                    .items_center()
                    .gap_1p5()
                    .cursor_pointer()
                    .when(is_active, |d| {
                        d.bg(rgb(active_bg))
                            .border_color(rgb(active_border))
                            .text_color(rgb(TEXT))
                    })
                    .when(!is_active, |d| {
                        d.border_color(transparent_black())
                            .text_color(inactive_tab_fg)
                            .hover(|s| s.bg(hover_overlay()).text_color(rgb(TEXT)))
                    })
                    .tooltip(move |window, cx| Tooltip::new(rel_tip.clone()).build(window, cx))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.activate_tab(ix, window, cx);
                    }))
                    .child(Icon::new(icon_name).size_3p5().text_color(rgb(icon_color)))
                    .when(is_lossy, |d| {
                        d.child(Icon::new(IconName::Lock).size_3().text_color(rgb(WARNING)))
                    })
                    .child(div().text_size(px(FONT_SMALL)).child(name))
                    .when(is_diff, |d| {
                        d.child(
                            div()
                                .text_size(px(11.))
                                .text_color(rgb(SUBTLE))
                                .child("비교"),
                        )
                    })
                    .when(dirty, |d| {
                        d.child(div().size(px(6.)).rounded_full().bg(rgb(INFO)))
                    })
                    .when(externally_changed, |d| {
                        d.child(div().size(px(6.)).rounded_full().bg(rgb(WARNING)))
                    })
                    .child(
                        div()
                            .id(("editor-tab-close", ix))
                            .ml_0p5()
                            .size(px(16.))
                            .rounded(px(4.))
                            .flex()
                            .items_center()
                            .justify_center()
                            .text_color(rgb(MUTED))
                            .hover(|s| s.bg(hover_overlay()).text_color(rgb(TEXT)))
                            .tooltip(|window, cx| {
                                Tooltip::new(keymap::tooltip_with_shortcut(
                                    "탭 닫기",
                                    keymap::ShortcutId::CloseTab,
                                ))
                                .build(window, cx)
                            })
                            .on_mouse_down(MouseButton::Left, |_, _, cx| {
                                cx.stop_propagation();
                            })
                            .on_click(cx.listener(move |this, _, window, cx| {
                                cx.stop_propagation();
                                this.close_tab(ix, window, cx);
                            }))
                            .child(Icon::new(IconName::Close).size_3()),
                    )
            }))
    }

    fn diff_header_bar(&self, tab: &DiffTab, cx: &mut Context<Self>) -> Div {
        let is_no_changes = matches!(
            tab.content,
            DiffContentState::Hunkless {
                reason: HunklessDiffReason::NoChanges,
                ..
            }
        );
        let (status_label, status_color) = if is_no_changes {
            ("검토 완료", SUCCESS)
        } else {
            let (_, color, _) = status_visual(tab.change.status);
            (tab.change.status.label(), color)
        };
        let path_label = if let Some(old) = &tab.change.old_path {
            format!("{} → {}", normalize_rel_path(old), tab.display_path)
        } else {
            tab.display_path.clone()
        };
        let encoding_label = match &tab.content {
            DiffContentState::Ready { encoding } => Some(encoding.label()),
            DiffContentState::Hunkless { encoding, .. } => encoding.map(Encoding::label),
            _ => None,
        };
        let is_split = self.diff_mode == DiffMode::Split;
        let ignore_ws = self.diff_options.ignore_whitespace;
        let ignore_eol = self.diff_options.ignore_line_endings;
        let diff_state_prev = tab.diff_state.clone();
        let diff_state_next = tab.diff_state.clone();
        let can_open_file = tab.change.status != ChangeStatus::Deleted;
        let rel_for_open = tab.relative_path.clone();

        div()
            .flex_shrink_0()
            .h(px(34.))
            .px_3()
            .bg(rgb(PANEL_BG))
            .border_b_1()
            .border_color(rgb(SEAM))
            .flex()
            .items_center()
            .gap_2()
            .text_size(px(FONT_SMALL))
            // 왼쪽: 상태 배지 + 상대 경로 + +/- 통계 + 인코딩
            .child(
                div()
                    .flex_shrink_0()
                    .px_1p5()
                    .py_0p5()
                    .rounded(px(4.))
                    .bg(rgb(HOVER_BG))
                    .text_size(px(11.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(rgb(status_color))
                    .child(status_label),
            )
            .child(
                div()
                    .min_w_0()
                    .truncate()
                    .text_color(rgb(TEXT))
                    .child(path_label),
            )
            .when(!tab.change.binary && tab.change.additions > 0, |d| {
                d.child(
                    div()
                        .flex_shrink_0()
                        .text_color(rgb(SUCCESS))
                        .child(format!("+{}", tab.change.additions)),
                )
            })
            .when(!tab.change.binary && tab.change.deletions > 0, |d| {
                d.child(
                    div()
                        .flex_shrink_0()
                        .text_color(rgb(DELETED))
                        .child(format!("-{}", tab.change.deletions)),
                )
            })
            .when_some(encoding_label, |d, enc| {
                d.child(div().flex_shrink_0().text_color(rgb(SUBTLE)).child(enc))
            })
            .child(div().flex_1())
            // 오른쪽: 좌우/한 줄 전환 + 공백/줄바꿈 무시 토글 + 이전/다음 변경 + 파일 열기
            .child(
                div()
                    .flex_shrink_0()
                    .flex()
                    .items_center()
                    .rounded(px(4.))
                    .bg(rgb(EDITOR_BG))
                    .p_0p5()
                    .gap_0p5()
                    .child(
                        diff_toggle_button(
                            "diff-mode-split",
                            Some(IconName::Columns2),
                            "좌우",
                            "좌우 나란히 비교",
                            is_split,
                        )
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.set_diff_mode(DiffMode::Split, cx);
                        })),
                    )
                    .child(
                        diff_toggle_button(
                            "diff-mode-unified",
                            Some(IconName::Rows2),
                            "한 줄",
                            "한 줄로 모아 비교",
                            !is_split,
                        )
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.set_diff_mode(DiffMode::Unified, cx);
                        })),
                    ),
            )
            .child(
                diff_toggle_button(
                    "diff-opt-whitespace",
                    None,
                    "공백 무시",
                    "공백 변경을 비교에서 숨김",
                    ignore_ws,
                )
                .on_click(cx.listener(|this, _, _, cx| {
                    this.toggle_diff_ignore_whitespace(cx);
                })),
            )
            .child(
                diff_toggle_button(
                    "diff-opt-eol",
                    None,
                    "줄바꿈 무시",
                    "CRLF / LF 줄바꿈 차이를 비교에서 숨김",
                    ignore_eol,
                )
                .on_click(cx.listener(|this, _, _, cx| {
                    this.toggle_diff_ignore_line_endings(cx);
                })),
            )
            .child(
                div()
                    .flex_shrink_0()
                    .flex()
                    .items_center()
                    .gap_0p5()
                    .child(
                        div()
                            .id("diff-prev-change")
                            .size(px(24.))
                            .rounded(px(4.))
                            .flex()
                            .items_center()
                            .justify_center()
                            .cursor_pointer()
                            .text_color(rgb(MUTED))
                            .hover(|s| s.bg(rgb(HOVER_BG)).text_color(rgb(TEXT)))
                            .tooltip(|window, cx| Tooltip::new("이전 변경").build(window, cx))
                            .on_click(cx.listener(move |_, _, _, cx| {
                                diff_state_prev.update(cx, |s, cx| s.previous_change(cx));
                            }))
                            .child(Icon::new(IconName::ArrowUp).size_3p5()),
                    )
                    .child(
                        div()
                            .id("diff-next-change")
                            .size(px(24.))
                            .rounded(px(4.))
                            .flex()
                            .items_center()
                            .justify_center()
                            .cursor_pointer()
                            .text_color(rgb(MUTED))
                            .hover(|s| s.bg(rgb(HOVER_BG)).text_color(rgb(TEXT)))
                            .tooltip(|window, cx| Tooltip::new("다음 변경").build(window, cx))
                            .on_click(cx.listener(move |_, _, _, cx| {
                                diff_state_next.update(cx, |s, cx| s.next_change(cx));
                            }))
                            .child(Icon::new(IconName::ArrowDown).size_3p5()),
                    ),
            )
            .when(can_open_file, |d| {
                d.child(
                    div()
                        .id("diff-open-source")
                        .flex_shrink_0()
                        .px_2()
                        .py_0p5()
                        .rounded(px(4.))
                        .bg(rgb(HOVER_BG))
                        .hover(|s| s.bg(rgb(SELECTED_BG)))
                        .cursor_pointer()
                        .flex()
                        .items_center()
                        .gap_1()
                        .text_color(rgb(TEXT))
                        .tooltip(|window, cx| {
                            Tooltip::new("편집 탭으로 열기 (줄을 누르면 그 줄로 이동)")
                                .build(window, cx)
                        })
                        .on_click(cx.listener(move |_, _, _, cx| {
                            cx.emit(EditorWorkspaceEvent::OpenFileFromDiff {
                                relative_path: rel_for_open.clone(),
                                line: None,
                            });
                        }))
                        .child(Icon::new(IconName::ExternalLink).size_3())
                        .child("파일 열기"),
                )
            })
    }

    /// 비교 탭 상단 "바뀐 함수" 칩 막대 (docs/stage4-contract.md 4장 9번).
    /// 칩을 누르면 그 함수로 이동하고, 우클릭 또는 돋보기 버튼으로 그 함수의 참조를 찾는다.
    fn diff_changed_symbols_strip(&self, tab: &DiffTab, cx: &mut Context<Self>) -> Option<Div> {
        if tab.changed_symbols.is_empty() {
            return None;
        }
        Some(
            div()
                .flex_shrink_0()
                .h(px(30.))
                .px_3()
                .bg(rgb(PANEL_BG))
                .border_b_1()
                .border_color(rgb(SEAM))
                .flex()
                .items_center()
                .gap_1p5()
                .text_size(px(11.))
                .child(
                    div()
                        .flex_shrink_0()
                        .text_color(rgb(MUTED))
                        .child(format!("바뀐 함수 {}개", tab.changed_symbols.len())),
                )
                .child(
                    div()
                        .id("diff-changed-symbols-list")
                        .flex_1()
                        .min_w_0()
                        .flex()
                        .items_center()
                        .gap_1()
                        .overflow_x_scroll()
                        .children(tab.changed_symbols.iter().enumerate().map(|(ix, sym)| {
                            let (icon, color) = symbol_kind_visual(sym.kind);
                            let name = sym.qualified_name();
                            let tip = format!(
                                "{name} (L{}) — 클릭: 함수로 이동 · 우클릭: 참조 찾기",
                                sym.line
                            );
                            let sym_jump = sym.clone();
                            let sym_right = sym.clone();
                            let sym_usages = sym.clone();

                            div()
                                .id(("diff-changed-sym-chip", ix))
                                .flex_shrink_0()
                                .h(px(22.))
                                .pl_1p5()
                                .pr_1()
                                .rounded(px(4.))
                                .bg(rgb(HOVER_BG))
                                .hover(|s| s.bg(rgb(SELECTED_BG)))
                                .cursor_pointer()
                                .flex()
                                .items_center()
                                .gap_1()
                                .tooltip(move |window, cx| {
                                    Tooltip::new(tip.clone()).build(window, cx)
                                })
                                .on_click(cx.listener(move |_, _, _, cx| {
                                    cx.emit(EditorWorkspaceEvent::JumpToSymbolFromDiff(
                                        sym_jump.clone(),
                                    ));
                                }))
                                .on_mouse_down(
                                    MouseButton::Right,
                                    cx.listener(move |_, _, _, cx| {
                                        cx.stop_propagation();
                                        cx.emit(EditorWorkspaceEvent::FindUsagesForSymbol(
                                            sym_right.clone(),
                                        ));
                                    }),
                                )
                                .child(Icon::new(icon).size_3().text_color(rgb(color)))
                                .child(div().text_color(rgb(TEXT)).child(name))
                                .child(
                                    div()
                                        .id(("diff-changed-sym-usages", ix))
                                        .size(px(16.))
                                        .rounded(px(3.))
                                        .flex()
                                        .items_center()
                                        .justify_center()
                                        .text_color(rgb(MUTED))
                                        .hover(|s| s.bg(rgb(PANEL_BG)).text_color(rgb(LINK)))
                                        .tooltip(|window, cx| {
                                            Tooltip::new("이 함수의 참조 찾기").build(window, cx)
                                        })
                                        .on_mouse_down(MouseButton::Left, |_, _, cx| {
                                            cx.stop_propagation();
                                        })
                                        .on_click(cx.listener(move |_, _, _, cx| {
                                            cx.stop_propagation();
                                            cx.emit(EditorWorkspaceEvent::FindUsagesForSymbol(
                                                sym_usages.clone(),
                                            ));
                                        }))
                                        .child(Icon::new(IconName::Search).size_3()),
                                )
                        })),
                ),
        )
    }

    fn diff_body(&self, tab: &DiffTab, cx: &mut Context<Self>) -> AnyElement {
        match &tab.content {
            DiffContentState::Loading => div()
                .size_full()
                .flex()
                .items_center()
                .justify_center()
                .text_color(rgb(MUTED))
                .child("변경 내용을 불러오는 중…")
                .into_any_element(),
            DiffContentState::Binary => div()
                .size_full()
                .flex()
                .flex_col()
                .items_center()
                .justify_center()
                .gap_1p5()
                .child(Icon::new(IconName::File).size_6().text_color(rgb(SUBTLE)))
                .child(div().text_color(rgb(TEXT)).child("바이너리 파일"))
                .child(
                    div()
                        .text_size(px(FONT_SMALL))
                        .text_color(rgb(SUBTLE))
                        .child("텍스트 비교를 지원하지 않는 파일이에요"),
                )
                .into_any_element(),
            DiffContentState::Hunkless { reason, .. } => {
                let (title, detail, show_disable_ignore) = match reason {
                    HunklessDiffReason::WhitespaceOrEolOnly => (
                        "공백 또는 줄바꿈만 바뀌었어요".to_string(),
                        "위의 공백 무시·줄바꿈 무시 설정을 끄면 차이를 확인할 수 있어요"
                            .to_string(),
                        true,
                    ),
                    HunklessDiffReason::RenamedOnly { from } => (
                        "내용 변경 없이 이름만 바뀌었어요".to_string(),
                        format!("{from} → {}", tab.display_path),
                        false,
                    ),
                    HunklessDiffReason::EmptyAdded => (
                        "빈 파일이 새로 추가됐어요".to_string(),
                        tab.display_path.clone(),
                        false,
                    ),
                    HunklessDiffReason::EmptyDeleted => (
                        "빈 파일이 삭제됐어요".to_string(),
                        tab.display_path.clone(),
                        false,
                    ),
                    HunklessDiffReason::NoChanges => (
                        "표시할 변경 내용이 없어요".to_string(),
                        "검토 기준점과 내용이 같아요".to_string(),
                        false,
                    ),
                };
                div()
                    .size_full()
                    .flex()
                    .flex_col()
                    .items_center()
                    .justify_center()
                    .gap_2()
                    .child(
                        Icon::new(IconName::CircleCheck)
                            .size_6()
                            .text_color(rgb(if show_disable_ignore { INFO } else { SUCCESS })),
                    )
                    .child(div().text_color(rgb(TEXT)).child(title))
                    .child(
                        div()
                            .text_size(px(FONT_SMALL))
                            .text_color(rgb(SUBTLE))
                            .child(detail),
                    )
                    .when(show_disable_ignore, |d| {
                        d.child(
                            div()
                                .id("diff-show-all-ws")
                                .mt_1()
                                .px_3()
                                .py_1()
                                .rounded(px(4.))
                                .bg(rgb(HOVER_BG))
                                .hover(|s| s.bg(rgb(SELECTED_BG)))
                                .cursor_pointer()
                                .text_size(px(FONT_SMALL))
                                .text_color(rgb(TEXT))
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.diff_options = DiffOptions {
                                        ignore_whitespace: false,
                                        ignore_line_endings: false,
                                    };
                                    cx.emit(EditorWorkspaceEvent::DiffOptionsChanged(
                                        this.diff_options,
                                    ));
                                    cx.notify();
                                }))
                                .child("무시 끄고 보기"),
                        )
                    })
                    .into_any_element()
            }
            DiffContentState::Error(err) => {
                let rel = tab.relative_path.clone();
                div()
                    .size_full()
                    .flex()
                    .flex_col()
                    .items_center()
                    .justify_center()
                    .gap_2()
                    .child(
                        div()
                            .px_3()
                            .py_2()
                            .rounded(px(6.))
                            .bg(rgb(WARNING_BG))
                            .text_size(px(FONT_SMALL))
                            .text_color(rgb(WARNING))
                            .child(err.clone()),
                    )
                    .child(
                        div()
                            .id("diff-retry")
                            .px_3()
                            .py_1()
                            .rounded(px(4.))
                            .bg(rgb(HOVER_BG))
                            .hover(|s| s.bg(rgb(SELECTED_BG)))
                            .cursor_pointer()
                            .text_size(px(FONT_SMALL))
                            .text_color(rgb(TEXT))
                            .on_click(cx.listener(move |_, _, _, cx| {
                                cx.emit(EditorWorkspaceEvent::RequestReloadDiff(rel.clone()));
                            }))
                            .child("다시 시도"),
                    )
                    .into_any_element()
            }
            DiffContentState::Ready { .. } => {
                let weak_click = cx.weak_entity();
                let weak_add = cx.weak_entity();
                let weak_render = cx.weak_entity();
                let display_path_click = tab.display_path.clone();
                let display_path_add = tab.display_path.clone();

                // 이 파일의 기존 지시 + 작성 중인 새 지시 입력창을 Diff 주석 목록으로 묶는다.
                let mut annotations: Vec<DiffAnnotation> = Vec::new();
                let mut entries: HashMap<ElementId, DiffAnnotationEntry> = HashMap::new();
                {
                    let diff_state_read = tab.diff_state.read(cx);
                    for note in &self.notes {
                        if normalize_rel_path(&note.path) != tab.display_path {
                            continue;
                        }
                        let annotation =
                            diff_annotation_for_note(diff_state_read, &tab.display_path, note);
                        let editing_input = self
                            .diff_editing
                            .as_ref()
                            .filter(|e| e.note_id == note.id)
                            .map(|e| e.input.clone());
                        entries.insert(
                            note_annotation_id(note.id),
                            DiffAnnotationEntry::Note {
                                note: Box::new(note.clone()),
                                editing_input,
                            },
                        );
                        annotations.push(annotation);
                    }
                }
                if let Some(composer) = self
                    .diff_composer
                    .as_ref()
                    .filter(|c| c.display_path == tab.display_path)
                {
                    let id = composer_annotation_id();
                    annotations.push(DiffAnnotation::line(id.clone(), composer.anchor.clone()));
                    entries.insert(
                        id,
                        DiffAnnotationEntry::Composer {
                            start_line: composer.start_line,
                            end_line: composer.end_line,
                            input: composer.input.clone(),
                        },
                    );
                }
                let entries = Rc::new(entries);

                let mut wrapper = div().size_full().child(
                    Diff::new(&tab.diff_state)
                        .h_full()
                        .header_visible(false)
                        .line_number(true)
                        .syntax_highlight(true)
                        .soft_wrap(false)
                        .hover_highlight(DiffHoverHighlight::Line)
                        .annotations(annotations)
                        .render_annotation(move |annotation, _window, _cx| {
                            let Some(entry) = entries.get(annotation.id()) else {
                                return div().into_any_element();
                            };
                            render_diff_annotation_card(entry, weak_render.clone())
                        })
                        .on_add_annotation(move |range, window, cx| {
                            let _ = weak_add.update(cx, |ws, cx| {
                                ws.open_diff_note_composer(&display_path_add, range, window, cx);
                            });
                        })
                        .on_line_click(move |position, _event, _window, cx| {
                            let _ = weak_click.update(cx, |ws, cx| {
                                ws.handle_diff_line_click(&display_path_click, position, cx);
                            });
                        }),
                );
                wrapper.style().text.font_fallbacks = Some(theme::editor_font_fallbacks(cx));
                wrapper.style().text.font_features = Some(theme::editor_no_ligatures());
                wrapper.into_any_element()
            }
        }
    }

    fn tab_banners(&self, tab: &OpenTab, cx: &mut Context<Self>) -> Option<Div> {
        let mut banners = Vec::new();

        if tab.format.is_lossy() {
            banners.push(
                div()
                    .px_3()
                    .py_1()
                    .bg(rgb(WARNING_BG))
                    .border_b_1()
                    .border_color(rgb(SEAM))
                    .flex()
                    .items_center()
                    .gap_2()
                    .text_size(px(FONT_SMALL))
                    .text_color(rgb(WARNING))
                    .child(Icon::new(IconName::Lock).size_3p5())
                    .child("변환 중 깨진 글자가 있어 원본 보호를 위해 읽기 전용으로 열었어요."),
            );
        }

        if tab.externally_changed {
            let path = tab.path.clone();
            banners.push(
                div()
                    .px_3()
                    .py_1()
                    .bg(rgb(WARNING_BG))
                    .border_b_1()
                    .border_color(rgb(SEAM))
                    .flex()
                    .items_center()
                    .gap_2()
                    .text_size(px(FONT_SMALL))
                    .child(
                        div()
                            .text_color(rgb(WARNING))
                            .child("이 파일이 밖에서 바뀌었어요 (저장하지 않은 편집이 있어요)."),
                    )
                    .child(div().flex_1())
                    .child(
                        div()
                            .id("banner-reload")
                            .px_2()
                            .py_0p5()
                            .rounded(px(4.))
                            .bg(rgb(ACCENT))
                            .text_color(rgb(0xffffff))
                            .cursor_pointer()
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.reload_tab(path.clone(), true, window, cx);
                            }))
                            .child("다시 불러오기"),
                    )
                    .child(
                        div()
                            .id("banner-dismiss-ext")
                            .px_2()
                            .py_0p5()
                            .rounded(px(4.))
                            .bg(rgb(HOVER_BG))
                            .text_color(rgb(TEXT))
                            .cursor_pointer()
                            .on_click(cx.listener(|this, _, _, cx| {
                                if let Some(tab) = this
                                    .active
                                    .and_then(|ix| this.tabs.get_mut(ix))
                                    .and_then(WorkspaceTab::as_file_mut)
                                {
                                    tab.externally_changed = false;
                                    cx.notify();
                                }
                            }))
                            .child("무시"),
                    ),
            );
        }

        if tab.large_file_degraded {
            let mb = tab.byte_len as f64 / (1024.0 * 1024.0);
            banners.push(
                div()
                    .px_3()
                    .py_1()
                    .bg(rgb(PANEL_BG))
                    .border_b_1()
                    .border_color(rgb(SEAM))
                    .flex()
                    .items_center()
                    .gap_2()
                    .text_size(px(FONT_SMALL))
                    .child(div().text_color(rgb(MUTED)).child(format!(
                        "큰 파일({mb:.1} MB)이라 구문 강조와 접기를 껐어요."
                    )))
                    .child(div().flex_1())
                    .child(
                        div()
                            .id("banner-enable-highlight")
                            .px_2()
                            .py_0p5()
                            .rounded(px(4.))
                            .bg(rgb(HOVER_BG))
                            .text_color(rgb(TEXT))
                            .cursor_pointer()
                            .hover(|s| s.bg(rgb(SELECTED_BG)))
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.enable_highlighting_on_active(window, cx);
                            }))
                            .child("강조 켜기"),
                    ),
            );
        }

        let rel_key = normalize_clangd_path_key(&tab.rel_path_buf);
        let abs_key = normalize_clangd_path_key(&tab.path);
        let missing_entry = self
            .missing_includes
            .get(&rel_key)
            .map(|inc| (rel_key.clone(), inc))
            .or_else(|| {
                self.missing_includes
                    .get(&abs_key)
                    .map(|inc| (abs_key.clone(), inc))
            });
        if let Some((dismiss_key, includes)) = missing_entry
            && !includes.is_empty()
        {
            let banner_text = format_missing_includes_banner(includes);
            let includes_for_dismiss = includes.clone();
            banners.push(
                div()
                    .px_3()
                    .py_1()
                    .bg(rgb(WARNING_BG))
                    .border_b_1()
                    .border_color(rgb(SEAM))
                    .flex()
                    .items_center()
                    .gap_2()
                    .text_size(px(FONT_SMALL))
                    .child(
                        Icon::new(IconName::TriangleAlert)
                            .size_3p5()
                            .flex_shrink_0()
                            .text_color(rgb(WARNING)),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_color(rgb(TEXT))
                            .child(banner_text),
                    )
                    .child(
                        div()
                            .id("banner-missing-inc-build")
                            .flex_shrink_0()
                            .px_2()
                            .py_0p5()
                            .rounded(px(4.))
                            .bg(rgb(ACCENT))
                            .text_color(rgb(0xffffff))
                            .cursor_pointer()
                            .hover(|s| s.bg(rgb(SELECTED_BG)))
                            .on_click(cx.listener(|_, _, _, cx| {
                                cx.emit(EditorWorkspaceEvent::TriggerSolutionBuild);
                            }))
                            .child("솔루션 빌드"),
                    )
                    .child(
                        div()
                            .id("banner-missing-inc-dismiss")
                            .flex_shrink_0()
                            .px_2()
                            .py_0p5()
                            .rounded(px(4.))
                            .bg(rgb(HOVER_BG))
                            .text_color(rgb(TEXT))
                            .cursor_pointer()
                            .hover(|s| s.bg(rgb(SELECTED_BG)))
                            .on_click(cx.listener(move |_, _, _, cx| {
                                cx.emit(EditorWorkspaceEvent::DismissMissingIncludes {
                                    key: dismiss_key.clone(),
                                    includes: includes_for_dismiss.clone(),
                                });
                            }))
                            .child("닫기"),
                    ),
            );
        }

        if let Some(notice) = &tab.notice {
            banners.push(
                div()
                    .px_3()
                    .py_1()
                    .bg(rgb(WARNING_BG))
                    .border_b_1()
                    .border_color(rgb(SEAM))
                    .flex()
                    .items_center()
                    .gap_2()
                    .text_size(px(FONT_SMALL))
                    .text_color(rgb(WARNING))
                    .child(notice.clone()),
            );
        }

        if banners.is_empty() {
            None
        } else {
            Some(div().flex_shrink_0().flex().flex_col().children(banners))
        }
    }

    /// 열린 편집 탭에 지시가 하나 이상 있을 때 상단에 띄우는 얇은 지시 요약 막대.
    fn file_notes_strip(&self, tab: &OpenTab, cx: &mut Context<Self>) -> Option<Div> {
        let file_notes: Vec<&Note> = self
            .notes
            .iter()
            .filter(|n| normalize_rel_path(&n.path) == tab.relative_path)
            .collect();
        if file_notes.is_empty() {
            return None;
        }
        let editor = tab.editor.clone();

        Some(
            div()
                .flex_shrink_0()
                .h(px(28.))
                .px_3()
                .bg(rgb(PANEL_BG))
                .border_b_1()
                .border_color(rgb(SEAM))
                .flex()
                .items_center()
                .gap_1p5()
                .text_size(px(11.))
                .child(
                    Icon::new(IconName::MessageSquare)
                        .size_3()
                        .flex_shrink_0()
                        .text_color(rgb(INFO)),
                )
                .child(
                    div()
                        .flex_shrink_0()
                        .text_color(rgb(MUTED))
                        .child(format!("지시 {}건", file_notes.len())),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .flex()
                        .items_center()
                        .gap_1()
                        .overflow_x_hidden()
                        .children(file_notes.iter().take(6).map(|note| {
                            let color = note_status_color(note.status);
                            let line = note.start_line as usize;
                            let range_label = format_line_range(note.start_line, note.end_line);
                            let label = format!("{range_label} · {}", note.status.label());
                            let tip = format!("{} (누르면 {range_label}로 이동)", note.text);
                            let ed_for_jump = editor.clone();
                            div()
                                .id(("file-note-chip", note.id as usize))
                                .flex_shrink_0()
                                .px_1p5()
                                .py_0p5()
                                .rounded(px(4.))
                                .bg(rgb(if note.status == NoteStatus::Changed {
                                    WARNING_BG
                                } else {
                                    HOVER_BG
                                }))
                                .hover(|s| s.bg(rgb(SELECTED_BG)))
                                .cursor_pointer()
                                .flex()
                                .items_center()
                                .gap_1()
                                .text_color(rgb(color))
                                .tooltip(move |window, cx| {
                                    Tooltip::new(tip.clone()).build(window, cx)
                                })
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    if this.editor_popup.take().is_some() {
                                        cx.notify();
                                    }
                                    let handle = ed_for_jump.focus_handle(cx);
                                    window.focus(&handle, cx);
                                    jump_to_location(&ed_for_jump, line, 0, false, window, cx);
                                }))
                                .child(div().size(px(5.)).rounded_full().bg(rgb(color)))
                                .child(label)
                        })),
                )
                .child(
                    div()
                        .id("file-note-add-btn")
                        .flex_shrink_0()
                        .px_2()
                        .py_0p5()
                        .rounded(px(4.))
                        .bg(rgb(HOVER_BG))
                        .hover(|s| s.bg(rgb(SELECTED_BG)))
                        .cursor_pointer()
                        .flex()
                        .items_center()
                        .gap_1()
                        .text_color(rgb(TEXT))
                        .tooltip(|window, cx| {
                            Tooltip::new(keymap::tooltip_with_shortcut(
                                "선택 줄에 지시 추가",
                                keymap::ShortcutId::AddNote,
                            ))
                            .build(window, cx)
                        })
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.open_note_composer_on_active(window, cx);
                        }))
                        .child(Icon::new(IconName::MessageSquarePlus).size_3())
                        .child("지시 추가"),
                ),
        )
    }

    /// 일반 편집 탭 오른쪽 위에 띄우는 지시 입력·확인 카드.
    fn editor_note_popup_overlay(
        &self,
        tab: &OpenTab,
        cx: &mut Context<Self>,
    ) -> Option<Stateful<Div>> {
        let popup = self.editor_popup.as_ref()?;
        if popup.file_path != tab.path {
            return None;
        }
        let line_label = format_line_range(popup.start_line, popup.end_line);
        let overlapping: Vec<&Note> = self
            .notes
            .iter()
            .filter(|n| {
                normalize_rel_path(&n.path) == popup.display_path
                    && n.start_line <= popup.end_line
                    && n.end_line >= popup.start_line
            })
            .collect();
        let input = popup.input.clone();
        let input_for_keys = input.clone();

        Some(
            div()
                .id("editor-note-popup")
                .absolute()
                .top_3()
                .right_4()
                .w(px(380.))
                .rounded(px(8.))
                .bg(rgb(PANEL_BG))
                .border_1()
                .border_color(rgb(ACCENT))
                .shadow_lg()
                .occlude()
                .p_3()
                .flex()
                .flex_col()
                .gap_2()
                .on_mouse_down(MouseButton::Left, |_, _, cx| {
                    cx.stop_propagation();
                })
                .on_mouse_down(MouseButton::Middle, |_, _, cx| {
                    cx.stop_propagation();
                })
                .on_mouse_up(MouseButton::Middle, |_, _, cx| {
                    cx.stop_propagation();
                })
                .on_mouse_down_out(cx.listener(|this, _, _, cx| {
                    if this.editor_popup.take().is_some() {
                        cx.notify();
                    }
                }))
                .capture_key_down(cx.listener(move |this, event: &KeyDownEvent, window, cx| {
                    if input_for_keys.read(cx).is_composing() {
                        return;
                    }
                    if event.keystroke.key == "escape" {
                        cx.stop_propagation();
                        this.dismiss_note_composer(window, cx);
                    } else if event.keystroke.key == "enter"
                        && (event.keystroke.modifiers.platform || event.keystroke.modifiers.control)
                    {
                        cx.stop_propagation();
                        this.commit_editor_note_popup(window, cx);
                    }
                }))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap_2()
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap_1p5()
                                .text_size(px(FONT_SMALL))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(rgb(TEXT))
                                .child(
                                    Icon::new(IconName::MessageSquarePlus)
                                        .size_3p5()
                                        .text_color(rgb(INFO)),
                                )
                                .child(format!("{} · {line_label}", popup.file_name)),
                        )
                        .child(
                            div()
                                .id("editor-note-popup-close")
                                .size(px(20.))
                                .rounded(px(4.))
                                .flex()
                                .items_center()
                                .justify_center()
                                .cursor_pointer()
                                .text_color(rgb(MUTED))
                                .hover(|s| s.bg(rgb(HOVER_BG)).text_color(rgb(TEXT)))
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.dismiss_note_composer(window, cx);
                                }))
                                .child(Icon::new(IconName::Close).size_3()),
                        ),
                )
                .when(!overlapping.is_empty(), |d| {
                    d.child(
                        div()
                            .flex()
                            .flex_col()
                            .gap_1()
                            .children(overlapping.into_iter().map(|note| {
                                let id = note.id;
                                let color = note_status_color(note.status);
                                div()
                                    .p_2()
                                    .rounded(px(4.))
                                    .bg(rgb(EDITOR_BG))
                                    .border_l_2()
                                    .border_color(rgb(color))
                                    .flex()
                                    .flex_col()
                                    .gap_1()
                                    .child(
                                        div()
                                            .flex()
                                            .items_center()
                                            .justify_between()
                                            .text_size(px(11.))
                                            .child(
                                                div()
                                                    .text_color(rgb(color))
                                                    .font_weight(FontWeight::SEMIBOLD)
                                                    .child(format!(
                                                        "{} · {}",
                                                        format_line_range(
                                                            note.start_line,
                                                            note.end_line
                                                        ),
                                                        note.status.label()
                                                    )),
                                            )
                                            .child(
                                                div()
                                                    .flex()
                                                    .items_center()
                                                    .gap_1()
                                                    .when(
                                                        matches!(
                                                            note.status,
                                                            NoteStatus::Sent | NoteStatus::Changed
                                                        ),
                                                        |b| {
                                                            b.child(
                                                                div()
                                                                    .id((
                                                                        "popup-note-resolve",
                                                                        id as usize,
                                                                    ))
                                                                    .px_1p5()
                                                                    .rounded(px(3.))
                                                                    .bg(rgb(HOVER_BG))
                                                                    .hover(|s| {
                                                                        s.bg(rgb(SELECTED_BG))
                                                                    })
                                                                    .cursor_pointer()
                                                                    .text_color(rgb(SUCCESS))
                                                                    .on_click(cx.listener(
                                                                        move |_, _, _, cx| {
                                                                            cx.emit(EditorWorkspaceEvent::SetNoteStatus {
                                                                                id,
                                                                                status: NoteStatus::Resolved,
                                                                            });
                                                                        },
                                                                    ))
                                                                    .child("확인 완료"),
                                                            )
                                                        },
                                                    )
                                                    .child(
                                                        div()
                                                            .id(("popup-note-del", id as usize))
                                                            .px_1()
                                                            .rounded(px(3.))
                                                            .cursor_pointer()
                                                            .text_color(rgb(SUBTLE))
                                                            .hover(|s| {
                                                                s.bg(rgb(HOVER_BG))
                                                                    .text_color(rgb(DELETED))
                                                            })
                                                            .on_click(cx.listener(
                                                                move |_, _, _, cx| {
                                                                    cx.emit(
                                                                        EditorWorkspaceEvent::DeleteNote(
                                                                            id,
                                                                        ),
                                                                    );
                                                                },
                                                            ))
                                                            .child("지우기"),
                                                    ),
                                            ),
                                    )
                                    .child(
                                        div()
                                            .text_size(px(FONT_SMALL))
                                            .text_color(rgb(TEXT))
                                            .child(note.text.clone()),
                                    )
                            })),
                    )
                })
                .child(Textarea::new(&input).h(px(76.)))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .justify_end()
                        .gap_1p5()
                        .child(
                            div()
                                .id("editor-note-cancel")
                                .px_2p5()
                                .py_1()
                                .rounded(px(4.))
                                .bg(rgb(HOVER_BG))
                                .hover(|s| s.bg(rgb(SELECTED_BG)))
                                .cursor_pointer()
                                .text_size(px(FONT_SMALL))
                                .text_color(rgb(TEXT))
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.dismiss_note_composer(window, cx);
                                }))
                                .child("취소"),
                        )
                        .child(
                            div()
                                .id("editor-note-save")
                                .px_2p5()
                                .py_1()
                                .rounded(px(4.))
                                .bg(rgb(ACCENT))
                                .hover(|s| s.bg(rgb(LINK)))
                                .cursor_pointer()
                                .text_size(px(FONT_SMALL))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(rgb(0xffffff))
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.commit_editor_note_popup(window, cx);
                                }))
                                .child("지시 저장"),
                        ),
                ),
        )
    }

    fn empty_state(&self) -> Div {
        div()
            .flex_1()
            .min_h_0()
            .bg(rgb(EDITOR_BG))
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .gap_2()
            .when_some(self.banner_error.clone(), |d, err| {
                d.child(
                    div()
                        .mb_3()
                        .px_3()
                        .py_1p5()
                        .rounded(px(6.))
                        .bg(rgb(WARNING_BG))
                        .text_size(px(FONT_SMALL))
                        .text_color(rgb(WARNING))
                        .child(err),
                )
            })
            .children(keymap::EMPTY_EDITOR_HINTS.iter().map(|&id| {
                let s = keymap::spec(id);
                div()
                    .flex()
                    .gap_3()
                    .child(
                        div()
                            .w(px(140.))
                            .flex()
                            .justify_end()
                            .text_color(rgb(MUTED))
                            .child(s.label),
                    )
                    .child(
                        div()
                            .w(px(190.))
                            .whitespace_nowrap()
                            .text_color(rgb(LINK))
                            .child(s.display()),
                    )
            }))
    }
}

impl Render for EditorWorkspace {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let window_active = window.is_window_active();
        let Some(active_ix) = self.active.filter(|&ix| ix < self.tabs.len()) else {
            return div()
                .track_focus(&self.focus_handle)
                .size_full()
                .flex()
                .flex_col()
                .bg(rgb(EDITOR_BG))
                .child(self.empty_state());
        };

        match &self.tabs[active_ix] {
            WorkspaceTab::File(active_tab) => {
                let readonly = active_tab.format.is_lossy();
                let is_cpp = symbols::is_cpp_file(&active_tab.path);
                let editor_entity = active_tab.editor.clone();
                let editor_for_overlay = editor_entity.clone();
                let separator_rows = active_tab.function_separator_rows.clone();
                let editor_for_menu = editor_entity.clone();
                let editor_for_down = editor_entity.clone();
                let editor_for_up = editor_entity.clone();
                let editor_for_mid_down = editor_entity.clone();
                let editor_for_mid_up = editor_entity.clone();
                let last_context_row = Rc::clone(&active_tab.last_context_row);
                let banners = self.tab_banners(active_tab, cx);
                let notes_strip = self.file_notes_strip(active_tab, cx);
                let popup = self.editor_note_popup_overlay(active_tab, cx);
                let fallbacks = theme::editor_font_fallbacks(cx);

                div()
                    .track_focus(&self.focus_handle)
                    .size_full()
                    .flex()
                    .flex_col()
                    .bg(rgb(EDITOR_BG))
                    .child(self.tab_bar(window_active, cx))
                    .when_some(banners, |d, b| d.child(b))
                    .when_some(notes_strip, |d, strip| d.child(strip))
                    .child(
                        div()
                            .relative()
                            .flex_1()
                            .min_h_0()
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(move |this, event: &MouseDownEvent, _, cx| {
                                    if is_cpp
                                        && event.click_count == 1
                                        && event.modifiers.secondary(cx)
                                        && !event.modifiers.alt
                                        && !event.modifiers.shift
                                        && editor_for_down
                                            .read(cx)
                                            .input_bounds()
                                            .contains(&event.position)
                                    {
                                        this.cmd_click_down = Some(event.position);
                                    } else {
                                        this.cmd_click_down = None;
                                    }
                                }),
                            )
                            .on_mouse_up(
                                MouseButton::Left,
                                cx.listener(move |this, event: &MouseUpEvent, _, cx| {
                                    if let Some(down_pos) = this.cmd_click_down.take()
                                        && event.modifiers.secondary(cx)
                                        && !event.modifiers.alt
                                        && !event.modifiers.shift
                                        && is_click_within_tolerance(down_pos, event.position)
                                        && editor_for_up.read(cx).selected_range().is_empty()
                                    {
                                        cx.emit(EditorWorkspaceEvent::GoToDefinitionRequested {
                                            anchor: Some(event.position),
                                        });
                                    }
                                }),
                            )
                            .on_mouse_down(
                                MouseButton::Middle,
                                cx.listener(move |this, event: &MouseDownEvent, _, cx| {
                                    if is_cpp
                                        && is_plain_middle_click(&event.modifiers)
                                        && matches!(
                                            editor_for_mid_down.read(cx).hit_test(event.position),
                                            Some(hit) if matches!(hit.area, InputHitArea::Text { .. })
                                        )
                                    {
                                        this.middle_click_down = Some(event.position);
                                    } else {
                                        this.middle_click_down = None;
                                    }
                                }),
                            )
                            .on_mouse_up(
                                MouseButton::Middle,
                                cx.listener(move |this, event: &MouseUpEvent, window, cx| {
                                    if let Some(down_pos) = this.middle_click_down.take()
                                        && is_plain_middle_click(&event.modifiers)
                                        && is_click_within_tolerance(down_pos, event.position)
                                        && let Some(hit) =
                                            editor_for_mid_up.read(cx).hit_test(event.position)
                                        && let InputHitArea::Text { offset, .. } = hit.area
                                    {
                                        editor_for_mid_up.update(cx, |state, cx| {
                                            let pos = state.text().offset_to_position(offset);
                                            state.set_cursor_position(pos, window, cx);
                                        });
                                        this.emit_status_if_changed(cx);
                                        cx.emit(EditorWorkspaceEvent::GoToDefinitionRequested {
                                            anchor: Some(event.position),
                                        });
                                    }
                                }),
                            )
                            .child({
                                let mut ed = Editor::new(&editor_entity)
                                    .h_full()
                                    .bordered(false)
                                    .readonly(readonly)
                                    .text_color(rgb(EDITOR_TEXT))
                                    .font_family(EDITOR_FONT_FAMILY)
                                    .font_features(theme::editor_no_ligatures())
                                    .text_size(px(EDITOR_FONT_SIZE))
                                    .line_height(px(EDITOR_LINE_HEIGHT))
                                    .gutter_style(
                                        GutterStyle::default()
                                            .with_line_number_color(rgb(EDITOR_LINE_NUMBER).into())
                                            .with_active_line_number_color(
                                                rgb(EDITOR_LINE_NUMBER).into(),
                                            ),
                                    )
                                    .context_menu(move |menu, _, cx| {
                                        let state = editor_for_menu.read(cx);
                                        let hit_row =
                                            state.context_menu_hit().and_then(|hit| hit.row);
                                        last_context_row.set(hit_row);
                                        let sel = state.selected_range();
                                        let (start_line, end_line) = if sel.start != sel.end {
                                            let rope = state.text();
                                            selection_line_range(
                                                rope.offset_to_position(sel.start),
                                                rope.offset_to_position(sel.end),
                                            )
                                        } else if let Some(row) = hit_row {
                                            let l = (row as u32).saturating_add(1);
                                            (l, l)
                                        } else {
                                            let l = state.cursor_position().line.saturating_add(1);
                                            (l, l)
                                        };
                                        let label = format!(
                                            "{}에 지시 추가",
                                            format_line_range(start_line, end_line)
                                        );
                                        let mut menu =
                                            menu.menu(label, Box::new(keymap::AddNote)).separator();
                                        if is_cpp {
                                            menu = menu
                                                .menu(
                                                    keymap::tooltip_with_shortcut(
                                                        "정의로 이동",
                                                        keymap::ShortcutId::GoToDefinition,
                                                    ),
                                                    Box::new(keymap::GoToDefinition),
                                                )
                                                .menu(
                                                    keymap::tooltip_with_shortcut(
                                                        "참조 찾기",
                                                        keymap::ShortcutId::FindUsages,
                                                    ),
                                                    Box::new(keymap::FindUsages),
                                                )
                                                .menu(
                                                    keymap::tooltip_with_shortcut(
                                                        "부르는 곳",
                                                        keymap::ShortcutId::ShowIncomingCalls,
                                                    ),
                                                    Box::new(keymap::ShowIncomingCalls),
                                                )
                                                .menu(
                                                    "부르는 대상",
                                                    Box::new(keymap::ShowOutgoingCalls),
                                                )
                                                .menu(
                                                    keymap::tooltip_with_shortcut(
                                                        "헤더↔소스 전환",
                                                        keymap::ShortcutId::SwitchHeaderSource,
                                                    ),
                                                    Box::new(keymap::SwitchHeaderSource),
                                                )
                                                .separator();
                                        }
                                        default_context_menu(
                                            menu,
                                            state.context_menu_capabilities(),
                                        )
                                    });
                                ed.style().text.font_fallbacks = Some(fallbacks);
                                ed
                            })
                            .child(editor_guides_overlay(editor_for_overlay, separator_rows))
                            .when_some(popup, |d, card| d.child(card)),
                    )
            }
            WorkspaceTab::Diff(active_diff) => {
                let header = self.diff_header_bar(active_diff, cx);
                let changed_strip = self.diff_changed_symbols_strip(active_diff, cx);
                let notice = active_diff.notice.clone();
                let body = self.diff_body(active_diff, cx);

                div()
                    .track_focus(&self.focus_handle)
                    .size_full()
                    .flex()
                    .flex_col()
                    .bg(rgb(EDITOR_BG))
                    .child(self.tab_bar(window_active, cx))
                    .child(header)
                    .when_some(changed_strip, |d, strip| d.child(strip))
                    .when_some(notice, |d, msg| {
                        d.child(
                            div()
                                .flex_shrink_0()
                                .px_3()
                                .py_1()
                                .bg(rgb(WARNING_BG))
                                .border_b_1()
                                .border_color(rgb(SEAM))
                                .text_size(px(FONT_SMALL))
                                .text_color(rgb(WARNING))
                                .child(msg),
                        )
                    })
                    .child(div().flex_1().min_h_0().size_full().child(body))
            }
        }
    }
}

/// 파일 확장자에 따른 Rider 계열 파일 종류 아이콘과 색을 돌려준다.
/// 헤더(`.h`/`.hpp` 등)는 보라, 소스(`.cpp`/`.c` 등)는 파랑, 그 외는 흐린 회색.
pub fn file_type_icon(path: &Path) -> (IconName, u32) {
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .map(|s| s.to_ascii_lowercase());
    match ext.as_deref() {
        Some("h" | "hpp" | "hh" | "hxx" | "inl" | "ixx") => (IconName::FileCode, ICON_HEADER),
        Some("cpp" | "cc" | "cxx" | "c" | "mm" | "m") => (IconName::FileCode, ICON_SOURCE),
        Some("sln") => (IconName::Layers, ACCENT),
        Some("vcxproj" | "filters" | "props" | "targets") => (IconName::Boxes, ICON_PROJECT),
        _ => (IconName::File, ICON_OTHER),
    }
}

/// 편집기 상태(`EditorState`)를 Rider 설정(들여쓰기 안내선, 검색, `#include` 접기 포함 하이라이터, 접힘 상자)으로 초기화한다.
fn build_configured_editor(
    lang: &'static str,
    folding: bool,
    content: String,
    include_groups: &[(usize, usize)],
    target_row_0: Option<usize>,
    window: &mut Window,
    cx: &mut Context<EditorWorkspace>,
) -> Entity<EditorState> {
    cx.new(|cx| {
        let mut state = EditorState::new(window, cx)
            .language(lang)
            .line_number(true)
            .soft_wrap(false)
            .indent_guides(true)
            .searchable(true)
            .folding(folding)
            .default_value(content);
        if folding {
            state.set_highlighter_factory(editor_folding::editor_highlighter_factory(), cx);
            state.set_fold_placeholder_renderer(
                Some(Rc::new(|_buffer_line| {
                    div()
                        .ml_1p5()
                        .px_1p5()
                        .h(px(18.))
                        .rounded(px(3.))
                        .bg(rgb(SURFACE_BG))
                        .border_1()
                        .border_color(rgb(EDITOR_FOLD_BORDER))
                        .flex()
                        .items_center()
                        .text_size(px(FONT_SMALL))
                        .text_color(rgb(EDITOR_FOLD_BORDER))
                        .child("...")
                        .into_any_element()
                })),
                cx,
            );
            if !include_groups.is_empty() {
                let candidates: Vec<FoldRange> = include_groups
                    .iter()
                    .map(|&(start, end_excl)| FoldRange::new(start, end_excl))
                    .collect();
                state.apply_highlighter_fold_candidates(candidates, cx);
                for &(start, end_excl) in include_groups {
                    // 이동 대상 줄이 이 `#include` 묶음 안이면 펼친 채로 둔다.
                    let contains_target =
                        target_row_0.is_some_and(|row| row >= start && row < end_excl);
                    if !contains_target {
                        state.set_folded(start, true, cx);
                    }
                }
            }
        }
        state
    })
}

/// 편집기 위에 포인터를 통과시키며 120열 오른쪽 여백선과 함수 정의 사이 1px 가로 구분선을 그린다.
fn editor_guides_overlay(
    editor: Entity<EditorState>,
    separator_rows: Vec<usize>,
) -> impl IntoElement {
    canvas(
        |_, _, _| {},
        move |_bounds, (), window, cx| {
            let state = editor.read(cx);
            // 첫 레이아웃 전에는 좌표가 아직 준비되지 않았다.
            if state.text_bounds().is_none() {
                return;
            }
            let Some(text_origin_x) = state.text_origin_offset() else {
                return;
            };
            // `text_bounds()`는 가로 스크롤 오프셋이 이미 더해진 값이라, 스크롤되지 않은 뷰포트 경계(`input_bounds()`)를 기준으로 계산한다.
            let viewport = state.input_bounds();
            let content_left = viewport.origin.x + text_origin_x;
            let content_right = viewport.right();
            if content_right <= content_left || viewport.size.height <= px(0.) {
                return;
            }
            let rule_color: Hsla = rgb(EDITOR_RULE).into();

            // 1. 오른쪽 여백선 (120열, 1px #4D4D4D)
            let run = TextRun {
                len: 1,
                font: Font {
                    family: EDITOR_FONT_FAMILY.into(),
                    features: theme::editor_no_ligatures(),
                    ..Default::default()
                },
                color: Hsla::transparent_black(),
                background_color: None,
                underline: None,
                strikethrough: None,
            };
            let char_width = window
                .text_system()
                .shape_line(SharedString::from("0"), px(EDITOR_FONT_SIZE), &[run], None)
                .width;
            if char_width > px(0.) {
                let scroll_x = state.scroll_offset().x;
                let ruler_x =
                    content_left + char_width * (EDITOR_RIGHT_MARGIN_COL as f32) + scroll_x;
                if ruler_x >= content_left && ruler_x < content_right {
                    window.paint_quad(fill(
                        Bounds::new(
                            point(ruler_x.round(), viewport.top()),
                            size(px(1.), viewport.size.height),
                        ),
                        rule_color,
                    ));
                }
            }

            // 2. 함수 구분선 (함수 정의 시작 줄 위쪽 1px #4D4D4D 가로줄)
            let line_width = content_right - content_left;
            for &row in &separator_rows {
                if let Some(row_b) = state.row_bounds(row) {
                    let y = row_b.top().round();
                    if y >= viewport.top() && y < viewport.bottom() {
                        window.paint_quad(fill(
                            Bounds::new(point(content_left, y), size(line_width, px(1.))),
                            rule_color,
                        ));
                    }
                }
            }
        },
    )
    .absolute()
    .inset_0()
}

/// 엔진 `outline` 결과에서 함수 구분선(`1px #4D4D4D`)을 그릴 0-based 줄 목록을 뽑는다.
/// 첫 번째 함수·메서드 정의를 제외한 이후 함수·메서드 정의들의 시작 줄 위에 구분선을 둔다.
pub fn compute_function_separator_rows(outline: &[OutlineItem]) -> Vec<usize> {
    let mut rows: Vec<usize> = outline
        .iter()
        .map(|item| &item.symbol)
        .filter(|s| {
            matches!(s.kind, SymbolKind::Function | SymbolKind::Method)
                && s.is_definition
                && s.line > 1
        })
        .map(|s| (s.line as usize).saturating_sub(1))
        .collect();
    rows.sort_unstable();
    rows.dedup();
    if rows.len() <= 1 {
        return Vec::new();
    }
    // 함수와 함수 사이(두 번째 함수 정의부터)에 가로줄을 그린다.
    rows.split_off(1)
}

fn is_ident_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_'
}

/// 커서 아래 강조 대상으로 삼을 식별자인지 확인한다 (길이 2 이상, 숫자 시작·C++ 기본 키워드 제외).
pub fn is_highlightable_identifier(word: &str) -> bool {
    let bytes = word.as_bytes();
    if bytes.len() < 2 {
        return false;
    }
    if !(bytes[0].is_ascii_alphabetic() || bytes[0] == b'_') {
        return false;
    }
    if !bytes.iter().all(|&b| is_ident_byte(b)) {
        return false;
    }
    !matches!(
        word,
        "if" | "else"
            | "for"
            | "while"
            | "do"
            | "switch"
            | "case"
            | "default"
            | "break"
            | "continue"
            | "return"
            | "goto"
            | "void"
            | "bool"
            | "char"
            | "short"
            | "int"
            | "long"
            | "float"
            | "double"
            | "signed"
            | "unsigned"
            | "auto"
            | "const"
            | "constexpr"
            | "static"
            | "extern"
            | "inline"
            | "virtual"
            | "override"
            | "final"
            | "explicit"
            | "mutable"
            | "volatile"
            | "class"
            | "struct"
            | "enum"
            | "union"
            | "namespace"
            | "using"
            | "typedef"
            | "typename"
            | "template"
            | "public"
            | "protected"
            | "private"
            | "this"
            | "true"
            | "false"
            | "nullptr"
            | "new"
            | "delete"
            | "sizeof"
            | "try"
            | "catch"
            | "throw"
            | "noexcept"
            | "include"
            | "define"
            | "ifdef"
            | "ifndef"
            | "endif"
            | "pragma"
    )
}

/// `text`의 바이트 오프셋 `offset`에 걸친 C++ 식별자를 돌려준다.
pub fn identifier_at_offset(text: &str, offset: usize) -> Option<&str> {
    let bytes = text.as_bytes();
    if bytes.is_empty() {
        return None;
    }
    let idx = if offset < bytes.len() && is_ident_byte(bytes[offset]) {
        offset
    } else if offset > 0 && offset <= bytes.len() && is_ident_byte(bytes[offset - 1]) {
        offset - 1
    } else {
        return None;
    };
    let mut start = idx;
    while start > 0 && is_ident_byte(bytes[start - 1]) {
        start -= 1;
    }
    let mut end = idx + 1;
    while end < bytes.len() && is_ident_byte(bytes[end]) {
        end += 1;
    }
    let word = text.get(start..end)?;
    is_highlightable_identifier(word).then_some(word)
}

/// `text`에서 단어 경계가 일치하는 `word`의 모든 UTF-8 바이트 범위를 최대 `max_matches`개까지 찾는다.
pub fn find_word_occurrences(text: &str, word: &str, max_matches: usize) -> Vec<Range<usize>> {
    if word.is_empty() || max_matches == 0 {
        return Vec::new();
    }
    let bytes = text.as_bytes();
    let wlen = word.len();
    let mut out = Vec::new();
    let mut cursor = 0;
    while let Some(rel) = text[cursor..].find(word) {
        let start = cursor + rel;
        let end = start + wlen;
        let left_ok = start == 0 || !is_ident_byte(bytes[start - 1]);
        let right_ok = end == bytes.len() || !is_ident_byte(bytes[end]);
        if left_ok && right_ok {
            out.push(start..end);
            if out.len() >= max_matches {
                break;
            }
        }
        cursor = end;
    }
    out
}

/// `text`에서 검색어 `query`와 일치하는 모든 UTF-8 바이트 범위를 찾는다 (찾은 글자 `#636668` 강조용).
pub fn find_substring_matches(
    text: &str,
    query: &str,
    case_insensitive: bool,
    max_matches: usize,
) -> Vec<Range<usize>> {
    if query.is_empty() || max_matches == 0 {
        return Vec::new();
    }
    let mut out = Vec::new();
    if !case_insensitive {
        let mut cursor = 0;
        while let Some(rel) = text[cursor..].find(query) {
            let start = cursor + rel;
            let end = start + query.len();
            out.push(start..end);
            if out.len() >= max_matches {
                break;
            }
            cursor = end;
        }
        return out;
    }
    // 대소문자 무시 검색은 ASCII 검색어에 대해 원본 UTF-8 바이트 인덱스를 정확히 유지한다.
    if query.is_ascii() {
        let qbytes = query.as_bytes();
        let bytes = text.as_bytes();
        let qlen = qbytes.len();
        let mut i = 0;
        while i + qlen <= bytes.len() {
            if bytes[i..i + qlen].eq_ignore_ascii_case(qbytes) {
                out.push(i..i + qlen);
                if out.len() >= max_matches {
                    break;
                }
                i += qlen;
            } else {
                i += 1;
            }
        }
        return out;
    }
    let q_lower = query.to_lowercase();
    let mut cursor = 0;
    while cursor < text.len() {
        if let Some(ch) = text[cursor..].chars().next() {
            let mut end = cursor;
            let mut acc = String::new();
            for c in text[cursor..].chars() {
                acc.extend(c.to_lowercase());
                end += c.len_utf8();
                if acc.len() >= q_lower.len() {
                    break;
                }
            }
            if acc == q_lower {
                out.push(cursor..end);
                if out.len() >= max_matches {
                    break;
                }
                cursor = end;
                continue;
            }
            cursor += ch.len_utf8();
        } else {
            break;
        }
    }
    out
}

fn refresh_file_tab_decorations(notes: &[Note], tab: &OpenTab, cx: &mut App) {
    let provider = NoteLineDecorations::from_notes(notes, &tab.relative_path);
    if provider.is_empty() {
        tab.note_decorations.clear(cx);
    } else {
        tab.note_decorations.set_provider(Rc::new(provider), cx);
    }
}

fn refresh_file_tab_build_diagnostics(tab: &OpenTab, cx: &mut App) {
    tab.editor.update(cx, |state, cx| {
        let rope = state.text().clone();
        let gpui_diags = build_gpui_diagnostics(&tab.tracked_diagnostics, &rope);
        if let Some(set) = state.diagnostics_mut() {
            set.reset(&rope);
            set.extend(gpui_diags);
        }
        cx.notify();
    });
    let provider = BuildDiagLineDecorations::from_tracked(&tab.tracked_diagnostics);
    if provider.is_empty() {
        tab.diag_decorations.clear(cx);
    } else {
        tab.diag_decorations.set_provider(Rc::new(provider), cx);
    }
}

/// 비교 탭 줄 아래에 끼워 넣는 인라인 지시 카드(기존 지시 / 새 지시 입력창).
fn render_diff_annotation_card(
    entry: &DiffAnnotationEntry,
    weak: WeakEntity<EditorWorkspace>,
) -> AnyElement {
    match entry {
        DiffAnnotationEntry::Composer {
            start_line,
            end_line,
            input,
        } => {
            let line_label = format_line_range(*start_line, *end_line);
            let input_for_keys = input.clone();
            let weak_keys = weak.clone();
            let weak_cancel = weak.clone();
            let weak_save = weak;
            div()
                .max_w(px(640.))
                .rounded(px(6.))
                .bg(rgb(PANEL_BG))
                .border_1()
                .border_color(rgb(ACCENT))
                .p_2p5()
                .flex()
                .flex_col()
                .gap_2()
                .on_mouse_down(MouseButton::Left, |_, _, cx| {
                    cx.stop_propagation();
                })
                .capture_key_down(move |event: &KeyDownEvent, window, cx| {
                    if input_for_keys.read(cx).is_composing() {
                        return;
                    }
                    if event.keystroke.key == "escape" {
                        cx.stop_propagation();
                        let _ = weak_keys.update(cx, |ws, cx| {
                            ws.dismiss_note_composer(window, cx);
                        });
                    } else if event.keystroke.key == "enter"
                        && (event.keystroke.modifiers.platform || event.keystroke.modifiers.control)
                    {
                        cx.stop_propagation();
                        let _ = weak_keys.update(cx, |ws, cx| {
                            ws.commit_diff_note_composer(window, cx);
                        });
                    }
                })
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap_1p5()
                        .text_size(px(FONT_SMALL))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(rgb(TEXT))
                        .child(
                            Icon::new(IconName::MessageSquarePlus)
                                .size_3p5()
                                .text_color(rgb(INFO)),
                        )
                        .child(format!("{line_label}에 지시 작성")),
                )
                .child(Textarea::new(input).h(px(72.)))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .justify_end()
                        .gap_1p5()
                        .child(
                            div()
                                .id("diff-note-composer-cancel")
                                .px_2p5()
                                .py_1()
                                .rounded(px(4.))
                                .bg(rgb(HOVER_BG))
                                .hover(|s| s.bg(rgb(SELECTED_BG)))
                                .cursor_pointer()
                                .text_size(px(FONT_SMALL))
                                .text_color(rgb(TEXT))
                                .on_click(move |_, window, cx| {
                                    cx.stop_propagation();
                                    let _ = weak_cancel.update(cx, |ws, cx| {
                                        ws.dismiss_note_composer(window, cx);
                                    });
                                })
                                .child("취소"),
                        )
                        .child(
                            div()
                                .id("diff-note-composer-save")
                                .px_2p5()
                                .py_1()
                                .rounded(px(4.))
                                .bg(rgb(ACCENT))
                                .hover(|s| s.bg(rgb(LINK)))
                                .cursor_pointer()
                                .text_size(px(FONT_SMALL))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(rgb(0xffffff))
                                .on_click(move |_, window, cx| {
                                    cx.stop_propagation();
                                    let _ = weak_save.update(cx, |ws, cx| {
                                        ws.commit_diff_note_composer(window, cx);
                                    });
                                })
                                .child("지시 저장"),
                        ),
                )
                .into_any_element()
        }
        DiffAnnotationEntry::Note {
            note,
            editing_input,
        } => {
            let id = note.id;
            let color = note_status_color(note.status);
            let line_label = format_line_range(note.start_line, note.end_line);
            let is_changed = note.status == NoteStatus::Changed;
            let is_resolved = note.status == NoteStatus::Resolved;
            let current_text = note.text.clone();
            let weak_edit = weak.clone();
            let weak_resolve = weak.clone();
            let weak_delete = weak.clone();

            div()
                .max_w(px(640.))
                .rounded(px(6.))
                .bg(rgb(if is_changed { WARNING_BG } else { PANEL_BG }))
                .border_1()
                .border_color(rgb(if is_changed { WARNING } else { SEAM }))
                .border_l_2()
                .border_color(rgb(color))
                .p_2p5()
                .flex()
                .flex_col()
                .gap_1p5()
                .on_mouse_down(MouseButton::Left, |_, _, cx| {
                    cx.stop_propagation();
                })
                .child(
                    div()
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap_2()
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap_1p5()
                                .text_size(px(11.))
                                .child(
                                    div()
                                        .px_1p5()
                                        .py_0p5()
                                        .rounded(px(4.))
                                        .bg(rgb(HOVER_BG))
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(rgb(color))
                                        .child(note.status.label()),
                                )
                                .child(div().text_color(rgb(LINK)).child(line_label))
                                .when_some(note.anchor.symbol.clone(), |d, sym| {
                                    d.child(div().text_color(rgb(MUTED)).child(sym))
                                }),
                        )
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap_1()
                                .text_size(px(11.))
                                .when(!is_resolved && editing_input.is_none(), |d| {
                                    d.child(
                                        div()
                                            .id(("diff-note-edit-btn", id as usize))
                                            .px_1p5()
                                            .py_0p5()
                                            .rounded(px(4.))
                                            .cursor_pointer()
                                            .flex()
                                            .items_center()
                                            .gap_1()
                                            .text_color(rgb(MUTED))
                                            .hover(|s| s.bg(rgb(HOVER_BG)).text_color(rgb(TEXT)))
                                            .on_click(move |_, window, cx| {
                                                cx.stop_propagation();
                                                let _ = weak_edit.update(cx, |ws, cx| {
                                                    ws.start_diff_note_edit(
                                                        id,
                                                        &current_text,
                                                        window,
                                                        cx,
                                                    );
                                                });
                                            })
                                            .child(Icon::new(IconName::Pencil).size_3())
                                            .child("고치기"),
                                    )
                                })
                                .when(
                                    matches!(note.status, NoteStatus::Sent | NoteStatus::Changed),
                                    |d| {
                                        d.child(
                                            div()
                                                .id(("diff-note-resolve-btn", id as usize))
                                                .px_1p5()
                                                .py_0p5()
                                                .rounded(px(4.))
                                                .bg(rgb(if is_changed {
                                                    SUCCESS
                                                } else {
                                                    HOVER_BG
                                                }))
                                                .text_color(rgb(if is_changed {
                                                    0x1e1e1e
                                                } else {
                                                    SUCCESS
                                                }))
                                                .when(is_changed, |b| {
                                                    b.font_weight(FontWeight::SEMIBOLD)
                                                })
                                                .hover(|s| {
                                                    s.bg(rgb(SELECTED_BG)).text_color(rgb(TEXT))
                                                })
                                                .cursor_pointer()
                                                .flex()
                                                .items_center()
                                                .gap_1()
                                                .on_click(move |_, _, cx| {
                                                    cx.stop_propagation();
                                                    let _ = weak_resolve.update(cx, |_, cx| {
                                                        cx.emit(
                                                            EditorWorkspaceEvent::SetNoteStatus {
                                                                id,
                                                                status: NoteStatus::Resolved,
                                                            },
                                                        );
                                                    });
                                                })
                                                .child(Icon::new(IconName::Check).size_3())
                                                .child("확인 완료"),
                                        )
                                    },
                                )
                                .child(
                                    div()
                                        .id(("diff-note-del-btn", id as usize))
                                        .px_1p5()
                                        .py_0p5()
                                        .rounded(px(4.))
                                        .cursor_pointer()
                                        .flex()
                                        .items_center()
                                        .gap_1()
                                        .text_color(rgb(SUBTLE))
                                        .hover(|s| s.bg(rgb(HOVER_BG)).text_color(rgb(DELETED)))
                                        .on_click(move |_, _, cx| {
                                            cx.stop_propagation();
                                            let _ = weak_delete.update(cx, |_, cx| {
                                                cx.emit(EditorWorkspaceEvent::DeleteNote(id));
                                            });
                                        })
                                        .child(Icon::new(IconName::Trash).size_3())
                                        .child("지우기"),
                                ),
                        ),
                )
                .child(if let Some(input) = editing_input {
                    let input_for_keys = input.clone();
                    let weak_keys = weak.clone();
                    let weak_cancel = weak.clone();
                    let weak_save = weak;
                    div()
                        .flex()
                        .flex_col()
                        .gap_1p5()
                        .capture_key_down(move |event: &KeyDownEvent, window, cx| {
                            if input_for_keys.read(cx).is_composing() {
                                return;
                            }
                            if event.keystroke.key == "escape" {
                                cx.stop_propagation();
                                let _ = weak_keys.update(cx, |ws, cx| {
                                    ws.dismiss_note_composer(window, cx);
                                });
                            } else if event.keystroke.key == "enter"
                                && (event.keystroke.modifiers.platform
                                    || event.keystroke.modifiers.control)
                            {
                                cx.stop_propagation();
                                let _ = weak_keys.update(cx, |ws, cx| {
                                    ws.commit_diff_note_edit(window, cx);
                                });
                            }
                        })
                        .child(Textarea::new(input).h(px(68.)))
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .justify_end()
                                .gap_1()
                                .child(
                                    div()
                                        .id(("diff-note-edit-cancel", id as usize))
                                        .px_2()
                                        .py_0p5()
                                        .rounded(px(4.))
                                        .bg(rgb(HOVER_BG))
                                        .hover(|s| s.bg(rgb(SELECTED_BG)))
                                        .cursor_pointer()
                                        .text_size(px(11.))
                                        .text_color(rgb(TEXT))
                                        .on_click(move |_, window, cx| {
                                            cx.stop_propagation();
                                            let _ = weak_cancel.update(cx, |ws, cx| {
                                                ws.dismiss_note_composer(window, cx);
                                            });
                                        })
                                        .child("취소"),
                                )
                                .child(
                                    div()
                                        .id(("diff-note-edit-save", id as usize))
                                        .px_2()
                                        .py_0p5()
                                        .rounded(px(4.))
                                        .bg(rgb(ACCENT))
                                        .hover(|s| s.bg(rgb(LINK)))
                                        .cursor_pointer()
                                        .text_size(px(11.))
                                        .text_color(rgb(0xffffff))
                                        .on_click(move |_, window, cx| {
                                            cx.stop_propagation();
                                            let _ = weak_save.update(cx, |ws, cx| {
                                                ws.commit_diff_note_edit(window, cx);
                                            });
                                        })
                                        .child("저장"),
                                ),
                        )
                        .into_any_element()
                } else {
                    div()
                        .text_size(px(FONT_SMALL))
                        .text_color(rgb(if is_resolved { MUTED } else { TEXT }))
                        .child(note.text.clone())
                        .into_any_element()
                })
                .into_any_element()
        }
    }
}

fn diff_toggle_button(
    id: &'static str,
    icon: Option<IconName>,
    label: &'static str,
    tip: &'static str,
    active: bool,
) -> Stateful<Div> {
    div()
        .id(id)
        .flex_shrink_0()
        .px_2()
        .py_0p5()
        .rounded(px(4.))
        .cursor_pointer()
        .flex()
        .items_center()
        .gap_1()
        .text_size(px(11.))
        .when(active, |d| {
            d.bg(rgb(TOGGLE_ACTIVE_BG)).text_color(rgb(TEXT))
        })
        .when(!active, |d| {
            d.text_color(rgb(MUTED)).hover(|s| s.bg(rgb(HOVER_BG)))
        })
        .tooltip(move |window, cx| Tooltip::new(tip).build(window, cx))
        .when_some(icon, |d, ic| d.child(Icon::new(ic).size_3()))
        .child(label)
}

/// 수식 키가 전혀 눌리지 않은 순수 마우스 가운데 버튼 클릭인지 판정한다.
fn is_plain_middle_click(modifiers: &Modifiers) -> bool {
    !modifiers.control
        && !modifiers.alt
        && !modifiers.shift
        && !modifiers.platform
        && !modifiers.function
}

/// 마우스 누름·뗌 좌표가 단순 클릭으로 인정할 허용 거리(4px 미만) 안인지 판정한다.
fn is_click_within_tolerance(down: Point<Pixels>, up: Point<Pixels>) -> bool {
    (up.x - down.x).abs() < px(4.) && (up.y - down.y).abs() < px(4.)
}

/// 대상 줄(`display_row`)이 화면 위쪽 1/3 부근에 오도록 세로 스크롤 오프셋(`<= 0.0`)을 계산한다.
///
/// 이미 현재 화면의 편안한 영역(위 15% ~ 아래 75%) 안에 들어 있고 강제 재정렬(`force_recenter`)이
/// 아니면 불필요한 스크롤 점프를 피하기 위해 `None`을 돌려준다.
pub fn compute_target_scroll_y(
    display_row: usize,
    line_height: f64,
    viewport_height: f64,
    current_scroll_y: f64,
    force_recenter: bool,
) -> Option<f64> {
    if line_height <= 0.0 || viewport_height <= line_height {
        return None;
    }
    let row_y = (display_row as f64) * line_height;
    let visible_top = (-current_scroll_y).max(0.0);
    let comfort_top = visible_top + viewport_height * 0.15;
    let comfort_bottom = visible_top + viewport_height * 0.75 - line_height;

    if !force_recenter && row_y >= comfort_top && row_y <= comfort_bottom {
        return None;
    }
    let desired_top = (row_y - viewport_height / 3.0).max(0.0);
    Some(-desired_top)
}

/// 에디터의 세로 스크롤을 대상 0-based 버퍼 줄(`row`) 기준 화면 위쪽 1/3에 맞춘다.
/// 레이아웃 정보가 아직 준비되지 않았으면 `false`를 돌려준다.
fn recenter_editor_row(
    state: &mut EditorState,
    row: usize,
    force_recenter: bool,
    cx: &mut Context<EditorState>,
) -> bool {
    let Some(line_height) = state.line_height() else {
        return false;
    };
    let bounds = state.text_bounds().unwrap_or_else(|| state.input_bounds());
    let viewport_h = f64::from(f32::from(bounds.size.height));
    let line_h = f64::from(f32::from(line_height));
    if viewport_h <= line_h || line_h <= 0.0 {
        return false;
    }
    let display_row = state.display_map().buffer_line_to_display_row(row);
    let current_y = state.scroll_y_f64();
    if let Some(target_y) =
        compute_target_scroll_y(display_row, line_h, viewport_h, current_y, force_recenter)
    {
        state.set_scroll_y_f64(target_y, cx);
    }
    true
}

/// 에디터 커서와 스크롤을 1-based `line`, 0-based UTF-8 바이트 `col_bytes`로 옮긴다.
///
/// 이동한 줄이 화면 맨 아래에 걸리지 않고 위쪽 1/3 부근에 오도록 스크롤을 맞춘다
/// (새로 연 탭은 첫 레이아웃이 끝난 다음 프레임에 한 번 더 맞춘다).
fn jump_to_location(
    editor: &Entity<EditorState>,
    line: usize,
    col_bytes: u32,
    newly_opened: bool,
    window: &mut Window,
    cx: &mut Context<EditorWorkspace>,
) {
    let row = line.saturating_sub(1);
    let char_col = if col_bytes == 0 {
        0
    } else {
        let state = editor.read(cx);
        let line_str = state.text().slice_line(row).to_string();
        byte_col_to_char_col(&line_str, col_bytes)
    };
    let pos = Position::new(row as u32, char_col);
    let centered_now = editor.update(cx, |state, cx| {
        state.set_cursor_position(pos, window, cx);
        recenter_editor_row(state, row, newly_opened, cx)
    });
    if !centered_now {
        let weak_editor = editor.downgrade();
        window.on_next_frame(move |window, cx| {
            let centered = weak_editor
                .update(cx, |state, cx| {
                    if state.cursor_position().line != pos.line {
                        return true;
                    }
                    recenter_editor_row(state, row, true, cx)
                })
                .unwrap_or(true);
            if !centered {
                let weak_again = weak_editor.clone();
                window.on_next_frame(move |_, cx| {
                    let _ = weak_again.update(cx, |state, cx| {
                        if state.cursor_position().line == pos.line {
                            recenter_editor_row(state, row, true, cx);
                        }
                    });
                });
            }
        });
    }
}

/// unified diff 패치에 실제 변경 덩어리(`@@ ... @@`)가 있는지 확인한다.
pub fn patch_has_hunks(patch: &str) -> bool {
    patch.lines().any(|line| line.starts_with("@@ "))
}

/// `@@` 변경 덩어리가 없는 패치의 안내 사유를 분류한다.
pub fn classify_hunkless_patch(
    status: ChangeStatus,
    old_path: Option<&Path>,
    options: DiffOptions,
) -> HunklessDiffReason {
    match status {
        ChangeStatus::Renamed => match old_path {
            Some(old) => HunklessDiffReason::RenamedOnly {
                from: normalize_rel_path(old),
            },
            None => HunklessDiffReason::NoChanges,
        },
        ChangeStatus::Modified if options.ignore_whitespace || options.ignore_line_endings => {
            HunklessDiffReason::WhitespaceOrEolOnly
        }
        ChangeStatus::Added => HunklessDiffReason::EmptyAdded,
        ChangeStatus::Deleted => HunklessDiffReason::EmptyDeleted,
        ChangeStatus::Modified => HunklessDiffReason::NoChanges,
    }
}

/// unified diff 패치를 `DiffFile` 목록으로 해석하고, C++ 계열 파일(`.h`/`.inl`/`.ipp` 포함)은
/// Visual Assist `"cpp"` 강조 언어로 지정한다.
pub fn parse_diff_files(patch: &str, fallback_path: &Path) -> Result<Vec<DiffFile>, String> {
    let parsed = DiffFile::parse(patch).map_err(|e| format!("비교 내용 해석 실패: {e}"))?;
    let files = parsed
        .into_iter()
        .map(|file| {
            let file_path = if file.path().is_empty() {
                fallback_path
            } else {
                Path::new(file.path().as_str())
            };
            if language_for_path(file_path) == "cpp" {
                file.with_language("cpp")
            } else {
                file
            }
        })
        .collect();
    Ok(files)
}

/// 비교 화면에서 클릭한 위치(`Original` 또는 `Modified`)에 대응하는 현재 파일의 1-based 줄 번호를 구한다.
pub fn resolve_editor_line(files: &[DiffFile], position: &DiffLinePosition) -> usize {
    if position.side() == DiffSide::Modified {
        return position.line().max(1);
    }
    let Some(file) = files
        .iter()
        .find(|f| f.path() == position.path())
        .or_else(|| files.first())
    else {
        return position.line().max(1);
    };

    let mut seen_target = false;
    let mut last_modified = None;
    for (line_pos, _) in file.source_lines() {
        if line_pos.side() == DiffSide::Modified {
            if seen_target {
                return line_pos.line().max(1);
            }
            last_modified = Some(line_pos.line());
        } else if line_pos.line() == position.line() {
            seen_target = true;
        }
    }
    last_modified.unwrap_or_else(|| position.line()).max(1)
}

/// 확장자에서 에디터 강조 언어 이름을 결정한다.
/// 게임 서버 C++ 헤더(`.h`, `.inl`, `.ipp`)도 모두 `"cpp"`로 연다.
pub fn language_for_path(path: &Path) -> &'static str {
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .map(|s| s.to_ascii_lowercase());
    match ext.as_deref() {
        Some("cpp" | "cc" | "cxx" | "c" | "h" | "hpp" | "hxx" | "hh" | "inl" | "ipp" | "tpp") => {
            "cpp"
        }
        Some("json") => "json",
        _ => "text",
    }
}

fn file_display_name(path: &Path) -> String {
    path.file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| path.display().to_string())
}

fn relative_display(path: &Path, project_root: Option<&Path>) -> String {
    if let Some(root) = project_root
        && let Ok(rel) = path.strip_prefix(root)
    {
        return rel.to_string_lossy().replace('\\', "/");
    }
    path.to_string_lossy().into_owned()
}

#[cfg(test)]
mod tests {
    use std::path::{Path, PathBuf};
    use std::time::{SystemTime, UNIX_EPOCH};

    use gpui_kit::component::diff::{DiffLinePosition, DiffSide};
    use ide_core::buildfiles::{self, IssueKind};
    use ide_core::notes::{NoteStatus, NoteStore};
    use ide_core::project::Project;
    use ide_core::review::{ChangeStatus, DiffOptions, ReviewRepo};
    use ide_core::text::{self, Encoding, LineEnding};

    use crate::changes_panel::{default_diff_options, issues_for_change};
    use crate::note_decorations::build_note_row_map;

    use super::{
        HunklessDiffReason, classify_hunkless_patch, language_for_path, parse_diff_files,
        patch_has_hunks, relative_display, resolve_editor_line,
    };

    #[test]
    fn detects_cpp_for_all_game_server_extensions() {
        for name in [
            "Session.h",
            "Session.H",
            "PacketHandler.cpp",
            "PacketHandler.CPP",
            "Math.inl",
            "Buffer.hpp",
            "Legacy.c",
        ] {
            assert_eq!(language_for_path(Path::new(name)), "cpp", "{name}");
        }
        assert_eq!(language_for_path(Path::new("config.json")), "json");
        assert_eq!(language_for_path(Path::new("CMakeLists.txt")), "text");
    }

    #[test]
    fn formats_relative_path_with_forward_slashes() {
        let root = Path::new("/work/game-server");
        let file = root.join("src").join("net").join("Session.cpp");
        assert_eq!(relative_display(&file, Some(root)), "src/net/Session.cpp");
        assert_eq!(
            relative_display(Path::new("/other/a.cpp"), Some(root)),
            "/other/a.cpp"
        );
    }

    #[test]
    fn parses_cpp_header_diff_with_cpp_language_override() {
        let patch = concat!(
            "diff --git a/src/net/PacketHandler.h b/src/net/PacketHandler.h\n",
            "--- a/src/net/PacketHandler.h\n",
            "+++ b/src/net/PacketHandler.h\n",
            "@@ -10,3 +20,4 @@ class GAME_API PacketHandler\n",
            "     void OnLogin();\n",
            "-    int old_id = 0;\n",
            "+    int new_id = 1;\n",
            "+    // 한글 주석\n",
            " };\n",
        );
        let files = parse_diff_files(patch, Path::new("src/net/PacketHandler.h")).unwrap();
        assert_eq!(files.len(), 1);
        assert_eq!(files[0].language().as_ref(), "cpp");
        assert_eq!(files[0].additions(), 2);
        assert_eq!(files[0].deletions(), 1);

        // Modified 쪽 줄 클릭 → 그대로 21행
        let mod_pos = DiffLinePosition::new("src/net/PacketHandler.h", DiffSide::Modified, 21);
        assert_eq!(resolve_editor_line(&files, &mod_pos), 21);

        // Original 쪽 삭제된 11행 클릭 → 대체된 Modified 21행으로 매핑
        let orig_pos = DiffLinePosition::new("src/net/PacketHandler.h", DiffSide::Original, 11);
        assert_eq!(resolve_editor_line(&files, &orig_pos), 21);
    }

    #[test]
    fn parses_deleted_tail_line_to_previous_modified_line() {
        let patch = concat!(
            "--- a/src/Item.inl\n",
            "+++ b/src/Item.inl\n",
            "@@ -5,2 +12,1 @@\n",
            " keep();\n",
            "-removed_tail();\n",
        );
        let files = parse_diff_files(patch, Path::new("src/Item.inl")).unwrap();
        assert_eq!(files[0].language().as_ref(), "cpp");
        let orig_pos = DiffLinePosition::new("src/Item.inl", DiffSide::Original, 6);
        assert_eq!(resolve_editor_line(&files, &orig_pos), 12);
    }

    #[test]
    fn opens_sample_game_server_with_engine() {
        let sample_root = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("..")
            .join("..")
            .join("samples")
            .join("game-server");
        let project = Project::open(&sample_root).expect("샘플 게임 서버 열기 실패");
        assert_eq!(project.name(), "game-server");

        let index = project.scan_files();
        assert!(!index.is_empty());
        let matches = index.search("olditem", 10);
        assert!(
            matches
                .iter()
                .any(|m| m.path.ends_with(Path::new("OldItem.cpp")))
        );

        let cp949 = text::load(&project.root().join("src/legacy/OldItem.cpp")).unwrap();
        assert_eq!(cp949.format.encoding(), Encoding::Cp949);
        assert_eq!(cp949.format.line_ending(), LineEnding::Crlf);
        assert!(!cp949.format.is_lossy());
        assert!(cp949.text.contains("오래된 아이템 코드"));
        assert_eq!(
            language_for_path(&project.root().join("src/legacy/OldItem.cpp")),
            "cpp"
        );

        let bom = text::load(&project.root().join("src/legacy/Config.h")).unwrap();
        assert_eq!(bom.format.encoding(), Encoding::Utf8Bom);
        assert_eq!(bom.format.line_ending(), LineEnding::Crlf);
        assert_eq!(
            language_for_path(&project.root().join("src/legacy/Config.h")),
            "cpp"
        );
    }

    #[test]
    fn classifies_hunkless_patches_for_whitespace_rename_and_empty_files() {
        assert!(!patch_has_hunks(""));
        assert!(!patch_has_hunks(
            "diff --git a/src/a.cpp b/src/a.cpp\nindex 111..222 100644\n"
        ));
        assert!(patch_has_hunks(
            "--- a/src/a.cpp\n+++ b/src/a.cpp\n@@ -1 +1 @@\n-a\n+b\n"
        ));

        let opt_default = default_diff_options();
        assert_eq!(
            classify_hunkless_patch(ChangeStatus::Modified, None, opt_default),
            HunklessDiffReason::WhitespaceOrEolOnly
        );
        assert_eq!(
            classify_hunkless_patch(
                ChangeStatus::Modified,
                None,
                DiffOptions {
                    ignore_whitespace: false,
                    ignore_line_endings: false,
                }
            ),
            HunklessDiffReason::NoChanges
        );
        assert_eq!(
            classify_hunkless_patch(
                ChangeStatus::Renamed,
                Some(Path::new(r"src\Old.cpp")),
                opt_default
            ),
            HunklessDiffReason::RenamedOnly {
                from: "src/Old.cpp".into()
            }
        );
        assert_eq!(
            classify_hunkless_patch(ChangeStatus::Added, None, opt_default),
            HunklessDiffReason::EmptyAdded
        );
        assert_eq!(
            classify_hunkless_patch(ChangeStatus::Deleted, None, opt_default),
            HunklessDiffReason::EmptyDeleted
        );
    }

    struct TempDirGuard(PathBuf);

    impl Drop for TempDirGuard {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn copy_sample_tree(src: &Path, dst: &Path) {
        std::fs::create_dir_all(dst).unwrap();
        for entry in std::fs::read_dir(src).unwrap() {
            let entry = entry.unwrap();
            let name = entry.file_name();
            if name == ".ide" || name == "generated" {
                continue;
            }
            let from = entry.path();
            let to = dst.join(&name);
            if entry.file_type().unwrap().is_dir() {
                copy_sample_tree(&from, &to);
            } else {
                std::fs::copy(&from, &to).unwrap();
            }
        }
    }

    /// 2단계 엔진(`ReviewRepo`, `buildfiles::check`)과 화면(`parse_diff_files`, `issues_for_change`,
    /// `resolve_editor_line`, 공백 무시, 검토 완료)을 `samples/game-server` 임시 복사본으로 통합 확인한다.
    #[test]
    fn stage2_end_to_end_review_diff_and_buildfiles_on_temp_sample() {
        let sample_root = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("..")
            .join("..")
            .join("samples")
            .join("game-server");
        let nonce = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let tmp =
            std::env::temp_dir().join(format!("ide-stage2-ui-test-{}-{nonce}", std::process::id()));
        let _guard = TempDirGuard(tmp.clone());
        copy_sample_tree(&sample_root, &tmp);

        let project = Project::open(&tmp).expect("임시 샘플 프로젝트 열기 실패");
        let repo = ReviewRepo::open(&project).expect("ReviewRepo 초기화 실패");

        // 처음 기준점 직후에는 바뀐 파일과 빌드 경고가 없어야 한다.
        let initial = repo.changes().unwrap();
        assert!(initial.files.is_empty());
        assert!(buildfiles::check(&project, &initial).is_empty());

        // 1) CP949 파일 수정 (한글 주석 추가)
        let cp949_path = project.root().join("src/legacy/OldItem.cpp");
        let mut decoded = text::load(&cp949_path).unwrap();
        decoded.text.push_str("// 2단계 검토 테스트 한글\n");
        text::save(&cp949_path, &decoded.text, &decoded.format).unwrap();

        // 2) 공백만 바꾼 파일
        let ws_path = project.root().join("src/net/PacketHandler.h");
        let ws_orig = text::load(&ws_path).unwrap();
        let ws_modified = ws_orig.text.replace("class ", "class   ");
        text::save(&ws_path, &ws_modified, &ws_orig.format).unwrap();

        // 3) 빌드 파일에 등록하지 않은 새 C++ 파일 추가
        let new_cpp = project.root().join("src/game/QuestSystem.cpp");
        std::fs::write(&new_cpp, "void UpdateQuest() {}\n").unwrap();

        let changes = repo.changes().unwrap();
        assert_eq!(changes.files.len(), 3);

        // 빌드 파일 짝 검사 경고 확인 및 변경 항목 매칭 확인
        let issues = buildfiles::check(&project, &changes);
        assert!(
            issues
                .iter()
                .any(|i| i.kind == IssueKind::Missing
                    && i.build_file.ends_with("GameServer.vcxproj")),
            "vcxproj 누락 경고 없음: {issues:?}"
        );
        assert!(
            issues
                .iter()
                .any(|i| i.kind == IssueKind::Missing && i.build_file.ends_with("CMakeLists.txt")),
            "CMakeLists.txt 누락 경고 없음: {issues:?}"
        );
        let added_change = changes
            .files
            .iter()
            .find(|f| f.path.ends_with("QuestSystem.cpp"))
            .unwrap();
        assert_eq!(added_change.status, ChangeStatus::Added);
        assert!(!issues_for_change(added_change, &issues).is_empty());

        // CP949 패치 → DiffFile 파싱 → Visual Assist C++ 언어 지정 & 한글 보존 확인
        let cp949_change = changes
            .files
            .iter()
            .find(|f| f.path.ends_with("OldItem.cpp"))
            .unwrap();
        let cp949_patch = repo
            .file_patch(&changes, &cp949_change.path, default_diff_options())
            .unwrap();
        assert_eq!(cp949_patch.encoding, Encoding::Cp949);
        assert!(!cp949_patch.binary);
        assert!(patch_has_hunks(&cp949_patch.patch));
        assert!(cp949_patch.patch.contains("2단계 검토 테스트 한글"));
        let parsed = parse_diff_files(&cp949_patch.patch, &cp949_change.path).unwrap();
        assert_eq!(parsed.len(), 1);
        assert_eq!(parsed[0].language().as_ref(), "cpp");

        // 공백만 바꾼 파일: ignore_whitespace=true면 @@ 없음 → WhitespaceOrEolOnly 안내
        let ws_change = changes
            .files
            .iter()
            .find(|f| f.path.ends_with("PacketHandler.h"))
            .unwrap();
        let opt_ignore_ws = DiffOptions {
            ignore_whitespace: true,
            ignore_line_endings: true,
        };
        let ws_patch_hidden = repo
            .file_patch(&changes, &ws_change.path, opt_ignore_ws)
            .unwrap();
        assert!(!patch_has_hunks(&ws_patch_hidden.patch));
        assert_eq!(
            classify_hunkless_patch(
                ws_change.status,
                ws_change.old_path.as_deref(),
                opt_ignore_ws
            ),
            HunklessDiffReason::WhitespaceOrEolOnly
        );

        // ignore_whitespace=false로 끄면 @@ 패치가 나타나고 `.h`도 `"cpp"` 강조
        let ws_patch_shown = repo
            .file_patch(
                &changes,
                &ws_change.path,
                DiffOptions {
                    ignore_whitespace: false,
                    ignore_line_endings: true,
                },
            )
            .unwrap();
        assert!(patch_has_hunks(&ws_patch_shown.patch));
        let ws_parsed = parse_diff_files(&ws_patch_shown.patch, &ws_change.path).unwrap();
        assert_eq!(ws_parsed[0].language().as_ref(), "cpp");

        // 검토 완료 → 목록과 경고 모두 비워짐
        repo.mark_reviewed().unwrap();
        let after = repo.changes().unwrap();
        assert!(after.files.is_empty());
        assert!(buildfiles::check(&project, &after).is_empty());
    }

    /// 3단계 엔진(`NoteStore`, tree-sitter 심볼 추출, `prepare_send`, `relocate`)과
    /// 화면 거터 행 매핑(`build_note_row_map`)을 `samples/game-server` 임시 복사본으로 통합 확인한다.
    #[test]
    fn stage3_end_to_end_notes_relocate_send_and_decorations_on_temp_sample() {
        let sample_root = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("..")
            .join("..")
            .join("samples")
            .join("game-server");
        let nonce = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let tmp =
            std::env::temp_dir().join(format!("ide-stage3-ui-test-{}-{nonce}", std::process::id()));
        let _guard = TempDirGuard(tmp.clone());
        copy_sample_tree(&sample_root, &tmp);

        let project = Project::open(&tmp).expect("임시 샘플 프로젝트 열기 실패");
        let mut store = NoteStore::load(&project).expect("NoteStore 열기 실패");
        assert!(store.notes().is_empty());

        // 1) PacketHandler::OnLogin 44~45행에 지시 추가 → 소속 심볼 자동 추출 확인
        let handler_rel = PathBuf::from("src/net/PacketHandler.cpp");
        let handler_abs = project.root().join(&handler_rel);
        let handler_loaded = text::load(&handler_abs).unwrap();
        let id1 = store.add(
            &handler_rel,
            44,
            45,
            &handler_loaded.text,
            "계정 문자열 길이 검사도 함께 넣어 주세요",
        );
        let note1 = store.get(id1).unwrap();
        assert_eq!(
            note1.anchor.symbol.as_deref(),
            Some("PacketHandler::OnLogin")
        );
        assert_eq!(note1.status, NoteStatus::Draft);

        // 2) CP949 파일에도 지시 추가 → 거터 행 매핑 확인
        let cp949_rel = PathBuf::from("src/legacy/OldItem.cpp");
        let cp949_loaded = text::load(&project.root().join(&cp949_rel)).unwrap();
        let id2 = store.add(&cp949_rel, 1, 2, &cp949_loaded.text, "한글 주석 정리");
        let row_map = build_note_row_map(store.notes(), "src/legacy/OldItem.cpp");
        assert_eq!(row_map.get(&0), Some(&NoteStatus::Draft));
        assert_eq!(row_map.get(&1), Some(&NoteStatus::Draft));

        // 3) `.ide/notes.json` 영속화 확인
        store.save().unwrap();
        let mut reloaded = NoteStore::load(&project).unwrap();
        assert_eq!(reloaded.notes().len(), 2);

        // 4) 보내기 준비 → `.ide/reviews/*.md` 생성, CP949 한글 인용, Sent 상태 전환
        let prepared = reloaded.prepare_send(&[id1, id2], "w1:p1").unwrap();
        reloaded.save().unwrap();
        assert!(prepared.review_file.exists());
        assert!(!prepared.prompt.contains('\n'));
        let review_md = std::fs::read_to_string(&prepared.review_file).unwrap();
        assert!(review_md.contains("PacketHandler::OnLogin"));
        assert!(review_md.contains("계정 문자열 길이 검사도 함께 넣어 주세요"));
        assert!(review_md.contains("오래된 아이템 코드"));
        assert_eq!(reloaded.get(id1).unwrap().status, NoteStatus::Sent);
        assert_eq!(reloaded.get(id2).unwrap().status, NoteStatus::Sent);

        // 5) 전송 실패 시 Draft로 되돌리고 저장하는 복구 경로 확인
        reloaded.set_status(id2, NoteStatus::Draft);
        reloaded.save().unwrap();
        assert_eq!(reloaded.get(id2).unwrap().status, NoteStatus::Draft);

        // 6) LLM이 위쪽에 3줄을 추가하고 OnLogin의 44행을 수정 → relocate가 줄 이동 + Changed 감지
        let edited_text = handler_loaded
            .text
            .replace(
                "void PacketHandler::OnLogin",
                "// line1\n// line2\n// line3\nvoid PacketHandler::OnLogin",
            )
            .replace(
                "result.result = packet.account[0] != '\\0' ? 0 : 1;",
                "result.result = (packet.account[0] != '\\0' && std::strlen(packet.account) < 32) ? 0 : 1;",
            );
        text::save(&handler_abs, &edited_text, &handler_loaded.format).unwrap();
        let touched = reloaded.relocate(&handler_rel, &edited_text);
        assert!(touched.contains(&id1));
        let relocated = reloaded.get(id1).unwrap();
        assert_eq!(relocated.status, NoteStatus::Changed);
        assert_eq!(relocated.start_line, 47);

        // 거터 행 매핑도 이동된 새 줄(0-based 46행)에 Changed 상태로 반영
        let updated_rows = build_note_row_map(reloaded.notes(), "src/net/PacketHandler.cpp");
        assert_eq!(updated_rows.get(&46), Some(&NoteStatus::Changed));
        assert!(!updated_rows.contains_key(&43));

        // 7) 확인 완료
        reloaded.set_status(id1, NoteStatus::Resolved);
        reloaded.save().unwrap();
        assert_eq!(reloaded.get(id1).unwrap().status, NoteStatus::Resolved);
    }

    /// 4단계 엔진(`SymbolIndex`, `MacroRules`, `counterparts`)과 화면 판정·묶음 로직
    /// (`resolve_goto_decision`, `group_usages`, `group_incoming_calls`, `active_outline_index`,
    /// `extract_changed_line_ranges`)을 `samples/game-server` 임시 복사본으로 통합 확인한다.
    #[test]
    fn stage4_end_to_end_symbols_navigation_usages_macros_and_diff_chips_on_temp_sample() {
        use ide_core::symbols::{MacroRules, SymbolFilter, SymbolIndex, SymbolKind, counterparts};

        use crate::changes_panel::normalize_rel_path;
        use crate::find_panel::{group_incoming_calls, group_usages};
        use crate::symbols_ui::{
            GotoDecision, active_outline_index, extract_changed_line_ranges, resolve_goto_decision,
        };

        fn find_pos(text: &str, needle_line: &str, word: &str) -> (u32, u32) {
            for (idx, line) in text.lines().enumerate() {
                if let Some(base) = line.find(needle_line) {
                    let off = line[base..].find(word).unwrap();
                    return ((idx + 1) as u32, (base + off) as u32);
                }
            }
            panic!("문장을 찾지 못함: {needle_line} ({word})");
        }

        let sample_root = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("..")
            .join("..")
            .join("samples")
            .join("game-server");
        let nonce = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let tmp =
            std::env::temp_dir().join(format!("ide-stage4-ui-test-{}-{nonce}", std::process::id()));
        let _guard = TempDirGuard(tmp.clone());
        copy_sample_tree(&sample_root, &tmp);

        let project = Project::open(&tmp).expect("임시 샘플 프로젝트 열기 실패");
        let file_index = project.scan_files();

        // 1) 매크로 설정 없이 전체 색인 → `class GAME_API PacketHandler` 자동 인식
        let (rules, warns) = MacroRules::load(&project).unwrap();
        assert!(warns.is_empty());
        let index = SymbolIndex::new(&project, rules);
        let mut last_progress = (0usize, 0usize);
        index.build(|done, total| {
            last_progress = (done, total);
        });
        assert!(index.is_ready());
        assert!(last_progress.1 > 0 && last_progress.0 == last_progress.1);

        let type_hits = index.search("PacketHandler", SymbolFilter::Types, 10);
        assert!(
            type_hits
                .iter()
                .any(|m| m.symbol.name == "PacketHandler" && m.symbol.kind == SymbolKind::Class),
            "GAME_API 클래스 자동 인식 실패: {type_hits:?}"
        );

        // 2) PacketHandler::OnLogin 안의 `Send(...)`에서 F12 → 단일 이동으로 PacketHandler::Send 정의
        let cpp_rel = PathBuf::from("src/net/PacketHandler.cpp");
        let h_rel = PathBuf::from("src/net/PacketHandler.h");
        let cpp_text = text::load(&project.root().join(&cpp_rel)).unwrap().text;
        let h_text = text::load(&project.root().join(&h_rel)).unwrap().text;

        let (send_line, send_col) = find_pos(&cpp_text, "Send(SC_LoginResult::kId", "Send");
        let lk_send = index
            .lookup(&cpp_rel, &cpp_text, send_line, send_col)
            .unwrap();
        let send_def = match resolve_goto_decision(&lk_send, &cpp_rel, send_line) {
            GotoDecision::Jump(sym) => sym,
            other => panic!("단일 정의 이동이어야 함: {other:?}"),
        };
        assert_eq!(send_def.qualified_name(), "PacketHandler::Send");
        assert!(send_def.is_definition);
        assert_eq!(
            normalize_rel_path(&send_def.path),
            "src/net/PacketHandler.cpp"
        );

        // 3) PacketHandler::Send 참조 찾기 + 호출하는 곳 묶음 (`session_.Send` 제외)
        let usages = index.usages_of(&send_def);
        assert!(
            usages.hidden_other_class >= 1,
            "다른 클래스(Session::Send) 제외 개수가 1 이상이어야 함: {usages:#?}"
        );
        let grouped = group_usages(&usages.items);
        assert!(grouped.calls.len() >= 2);
        assert!(!grouped.defs_decls.is_empty());

        let incoming = group_incoming_calls(&usages.items);
        let caller_names: Vec<&str> = incoming.callers.iter().map(|(c, _)| c.as_str()).collect();
        assert!(caller_names.contains(&"PacketHandler::OnLogin"));
        assert!(caller_names.contains(&"PacketHandler::OnChat"));

        // 4) 정의↔선언 오가기 및 클래스 정의 위 → lookup.here로 참조 찾기 전환
        let (on_login_line, on_login_col) =
            find_pos(&cpp_text, "void PacketHandler::OnLogin", "OnLogin");
        let lk_def = index
            .lookup(&cpp_rel, &cpp_text, on_login_line, on_login_col)
            .unwrap();
        match resolve_goto_decision(&lk_def, &cpp_rel, on_login_line) {
            GotoDecision::Jump(sym) => {
                assert_eq!(normalize_rel_path(&sym.path), "src/net/PacketHandler.h");
                assert!(!sym.is_definition);
            }
            other => panic!("정의에서 선언으로 이동해야 함: {other:?}"),
        }

        let (cls_line, cls_col) =
            find_pos(&h_text, "class GAME_API PacketHandler", "PacketHandler");
        let lk_cls = index.lookup(&h_rel, &h_text, cls_line, cls_col).unwrap();
        match resolve_goto_decision(&lk_cls, &h_rel, cls_line) {
            GotoDecision::FallbackToUsages(Some(here)) => {
                assert_eq!(here.name, "PacketHandler");
            }
            other => panic!("클래스 정의 위에서는 here로 참조 찾기 전환이어야 함: {other:?}"),
        }

        // 5) 지역 변수(SymbolKind::Local) 정의 이동 & 선언 위 참조 찾기
        let (local_use_line, local_use_col) = find_pos(&cpp_text, "result.playerId =", "result");
        let lk_local = index
            .lookup(&cpp_rel, &cpp_text, local_use_line, local_use_col)
            .unwrap();
        let local_sym = match resolve_goto_decision(&lk_local, &cpp_rel, local_use_line) {
            GotoDecision::Jump(sym) => sym,
            other => panic!("지역 변수 선언으로 바로 이동해야 함: {other:?}"),
        };
        assert_eq!(local_sym.kind, SymbolKind::Local);
        let local_usages = index.usages_of(&local_sym);
        assert!(local_usages.items.len() >= 4);

        // 6) `.ide/macros.txt` 생성 → `DECLARE_PACKET(struct 1)` + `END_PACKET()` 저장 → 재색인 → `CS_Login` F12
        let macros_path = MacroRules::ensure_file(&project).unwrap();
        assert!(macros_path.exists());
        let mut macro_text = std::fs::read_to_string(&macros_path).unwrap();
        macro_text.push_str("\nDECLARE_PACKET(struct 1)\nEND_PACKET()\n");
        std::fs::write(&macros_path, macro_text).unwrap();

        let (new_rules, new_warns) = MacroRules::load(&project).unwrap();
        assert!(new_warns.is_empty(), "매크로 경고 없음 기대: {new_warns:?}");
        index.set_rules(new_rules);
        index.build(|_, _| {});

        let (pkt_line, pkt_col) = find_pos(&cpp_text, "const CS_Login& packet", "CS_Login");
        let lk_pkt = index
            .lookup(&cpp_rel, &cpp_text, pkt_line, pkt_col)
            .unwrap();
        let pkt_sym = match resolve_goto_decision(&lk_pkt, &cpp_rel, pkt_line) {
            GotoDecision::Jump(sym) => sym,
            other => {
                panic!("CS_Login은 Packets.h의 DECLARE_PACKET 줄로 바로 이동해야 함: {other:?}")
            }
        };
        assert_eq!(normalize_rel_path(&pkt_sym.path), "src/net/Packets.h");
        assert!(pkt_sym.from_macro);

        // 7) 구조(outline) + 활성 커서 항목 강조
        let outline = index.outline(&h_rel, &h_text);
        assert!(outline.iter().any(|i| i.symbol.name == "PacketHandler"));
        let (decl_login_line, _) = find_pos(&h_text, "void OnLogin", "OnLogin");
        let active_ix = active_outline_index(&outline, decl_login_line).unwrap();
        assert_eq!(outline[active_ix].symbol.name, "OnLogin");

        // 8) 헤더↔소스 전환
        let h_pairs = counterparts(&file_index, &h_rel);
        assert_eq!(
            h_pairs.first().map(|p| normalize_rel_path(p)).as_deref(),
            Some("src/net/PacketHandler.cpp")
        );
        let cpp_pairs = counterparts(&file_index, &cpp_rel);
        assert_eq!(
            cpp_pairs.first().map(|p| normalize_rel_path(p)).as_deref(),
            Some("src/net/PacketHandler.h")
        );

        // 9) 비교 탭 "바뀐 함수" 칩 파이프라인 (ReviewRepo 패치 → extract_changed_line_ranges → symbols_in_lines)
        let repo = ReviewRepo::open(&project).unwrap();
        let loaded = text::load(&project.root().join(&cpp_rel)).unwrap();
        let edited = loaded.text.replace(
            "result.playerId = result.result == 0 ? session_.Id() : 0;",
            "result.playerId = result.result == 0 ? session_.Id() : 0; // 4단계 변경",
        );
        assert_ne!(edited, loaded.text);
        text::save(&project.root().join(&cpp_rel), &edited, &loaded.format).unwrap();
        index.update_file(&cpp_rel);

        let changes = repo.changes().unwrap();
        let patch = repo
            .file_patch(&changes, &cpp_rel, default_diff_options())
            .unwrap();
        let ranges = extract_changed_line_ranges(&patch.patch);
        assert!(!ranges.is_empty());
        let changed_syms = index.symbols_in_lines(&cpp_rel, &edited, &ranges);
        assert!(
            changed_syms
                .iter()
                .any(|s| s.qualified_name() == "PacketHandler::OnLogin"),
            "바뀐 함수에 PacketHandler::OnLogin이 잡혀야 함: {changed_syms:?}"
        );
    }

    #[test]
    fn computes_top_third_scroll_y_for_jumped_lines() {
        use super::compute_target_scroll_y;

        // 줄 높이 20px, 화면 높이 600px (30줄), 현재 맨 위(scroll_y = 0)
        // 이미 안전 구간(상단 15%~85%, 즉 90px~510px) 안인 10번 행(200px)이면 이동 안 함
        assert_eq!(compute_target_scroll_y(10, 20.0, 600.0, 0.0, false), None);

        // force_recenter=true(새 파일 열기 직후)이면 안전 구간 안이어도 상단 1/3(200px)에 맞춤
        // 10번 행(200px) → desired_top = 0 → scroll_y = 0.0
        assert_eq!(
            compute_target_scroll_y(10, 20.0, 600.0, 0.0, true),
            Some(0.0)
        );

        // 화면 밖 50번 행(1000px)으로 점프 → desired_top = 1000 - 200 = 800 → scroll_y = -800.0
        assert_eq!(
            compute_target_scroll_y(50, 20.0, 600.0, 0.0, false),
            Some(-800.0)
        );

        // 맨 아래 가장자리 근처(28번 행 = 560px > 510px)여도 상단 1/3으로 재배치
        assert_eq!(
            compute_target_scroll_y(28, 20.0, 600.0, 0.0, false),
            Some(-360.0)
        );

        // 파일 맨 위쪽(2번 행 = 40px)으로 점프하면 음수가 되지 않고 0.0으로 클램프
        assert_eq!(
            compute_target_scroll_y(2, 20.0, 600.0, -500.0, false),
            Some(0.0)
        );
    }

    #[test]
    fn validates_plain_middle_click_and_click_tolerance() {
        use gpui_kit::{Modifiers, point, px};

        use super::{is_click_within_tolerance, is_plain_middle_click};

        assert!(is_plain_middle_click(&Modifiers::none()));
        assert!(!is_plain_middle_click(&Modifiers {
            control: true,
            ..Modifiers::none()
        }));
        assert!(!is_plain_middle_click(&Modifiers {
            alt: true,
            ..Modifiers::none()
        }));
        assert!(!is_plain_middle_click(&Modifiers {
            platform: true,
            ..Modifiers::none()
        }));

        let p0 = point(px(100.), px(200.));
        assert!(is_click_within_tolerance(p0, point(px(103.), px(197.))));
        assert!(!is_click_within_tolerance(p0, point(px(105.), px(200.))));
        assert!(!is_click_within_tolerance(p0, point(px(100.), px(204.))));
    }

    #[test]
    fn finds_cursor_identifier_and_whole_word_occurrences() {
        use super::{find_word_occurrences, identifier_at_offset};

        let code = "void Session::Send(int id) { session_id = id; Send(id); }";
        // "Send" 위 커서
        let send_at = code.find("Send").unwrap();
        assert_eq!(identifier_at_offset(code, send_at), Some("Send"));
        assert_eq!(identifier_at_offset(code, send_at + 4), Some("Send"));
        // 키워드 "void", "int"는 강조 대상에서 제외
        assert_eq!(identifier_at_offset(code, 0), None);
        // "id"는 단어 경계 일치만 잡히고 "session_id" 안에는 안 걸린다.
        let id_ranges = find_word_occurrences(code, "id", 100);
        assert_eq!(id_ranges.len(), 3);
        for r in &id_ranges {
            assert_eq!(&code[r.clone()], "id");
        }
    }

    #[test]
    fn computes_function_separator_rows_between_definitions() {
        use std::path::PathBuf;

        use ide_core::symbols::{OutlineItem, Symbol, SymbolKind};

        use super::compute_function_separator_rows;

        let mk = |name: &str, kind: SymbolKind, is_def: bool, line: u32| OutlineItem {
            symbol: Symbol {
                name: name.into(),
                scope: Some("Session".into()),
                kind,
                path: PathBuf::from("src/Session.cpp"),
                line,
                col: 0,
                end_line: line + 5,
                is_definition: is_def,
                from_macro: false,
            },
            depth: 0,
        };

        let syms = vec![
            mk("Session", SymbolKind::Class, true, 5),
            mk("Init", SymbolKind::Method, false, 7), // 선언은 제외
            mk("Init", SymbolKind::Method, true, 12), // 첫 메서드 정의 (위엔 구분선 없음)
            mk("Send", SymbolKind::Method, true, 25), // 두 번째 메서드 정의 → row 24
            mk("Close", SymbolKind::Function, true, 40), // 세 번째 함수 정의 → row 39
        ];
        assert_eq!(compute_function_separator_rows(&syms), vec![24, 39]);
    }

    #[test]
    fn maps_file_extensions_to_rider_icon_colors() {
        use std::path::Path;

        use super::file_type_icon;
        use crate::theme::{ICON_HEADER, ICON_OTHER, ICON_SOURCE};

        assert_eq!(file_type_icon(Path::new("net/Session.h")).1, ICON_HEADER);
        assert_eq!(file_type_icon(Path::new("net/Session.hpp")).1, ICON_HEADER);
        assert_eq!(file_type_icon(Path::new("net/Session.cpp")).1, ICON_SOURCE);
        assert_eq!(file_type_icon(Path::new("README.md")).1, ICON_OTHER);
    }

    #[test]
    fn finds_substring_matches_case_sensitive_and_insensitive() {
        use super::find_substring_matches;

        let text = "SendPacket sendpacket 한글검색 SEND";
        let sens = find_substring_matches(text, "Send", false, 100);
        assert_eq!(sens.len(), 1);
        assert_eq!(&text[sens[0].clone()], "Send");

        let insens = find_substring_matches(text, "send", true, 100);
        assert_eq!(insens.len(), 3);
        assert_eq!(&text[insens[0].clone()], "Send");
        assert_eq!(&text[insens[1].clone()], "send");
        assert_eq!(&text[insens[2].clone()], "SEND");

        let kr = find_substring_matches(text, "한글", true, 100);
        assert_eq!(kr.len(), 1);
        assert_eq!(&text[kr[0].clone()], "한글");
    }
}
