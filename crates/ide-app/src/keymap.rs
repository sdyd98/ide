//! Rider 키맵 (docs/plan.md 3-8, docs/decisions.md, docs/stage4-contract.md 5장).
//!
//! 화면에 보여 주는 단축키 안내 문구와 실제 GPUI 키 바인딩을 이 파일 한 곳에서 만든다.
//! macOS는 Windows 값에서 `Ctrl → ⌘`, `Alt → ⌥`로만 바꾼 규칙을 따른다.

use std::time::{Duration, Instant};

use gpui_kit::{App, KeyBinding, Modifiers, actions};

/// 워크벤치 전역 단축키가 동작하는 키 컨텍스트.
pub const WORKBENCH_CONTEXT: &str = "Workbench";

actions!(
    ide,
    [
        /// 어디서나 검색 (⌥⌘J / Ctrl+Alt+J, ⇧ 두 번). 파일·심볼·명령을 함께 찾는다.
        SearchEverywhere,
        /// 파일로 이동 (⌥⌘L / Ctrl+Alt+L).
        GoToFile,
        /// 최근 파일 (⌘, / Ctrl+,).
        RecentFiles,
        /// 프로젝트(탐색기) 도구 창 열고 닫기 (⌥1 / Alt+1).
        ToggleProjectPanel,
        /// 탐색기에서 현재 열린 파일 위치 찾기 (⌥⇧L / Alt+Shift+L).
        LocateCurrentFile,
        /// 솔루션 또는 폴더 열기 (⌘O / Ctrl+O).
        OpenProject,
        /// 폴더 열기 (단축키 없음).
        OpenFolder,
        /// 현재 열린 파일 저장 (⌘S / Ctrl+S).
        SaveFile,
        /// 현재 탭 닫기 (⌥⌘W·⌘W / Ctrl+Alt+W).
        CloseTab,
        /// 선택 줄에 지시 메모 추가 (⇧⌘M / Ctrl+Shift+M).
        AddNote,
        /// 팝업 닫기 / 에디터로 포커스 복귀 (Esc).
        FocusEditor,
        /// 정의로 이동 (F12, ⌘/Ctrl+클릭, 마우스 가운데 클릭).
        GoToDefinition,
        /// 참조 찾기 → 아래 찾기 도구 창 (⇧F12 / Shift+F12).
        FindUsages,
        /// 사용처 팝업 (⇧⌥F / Shift+Alt+F).
        ShowUsages,
        /// 호출하는 곳 → 찾기 도구 창 (⌥⌘F / Ctrl+Alt+F).
        ShowIncomingCalls,
        /// 부르는 대상 → 찾기 도구 창 (단축키 없음, 명령 목록·편집기 메뉴).
        ShowOutgoingCalls,
        /// 파일 멤버로 이동 팝업 (⌥\ / Alt+\).
        FileStructurePopup,
        /// 구조 도구 창 열고 닫기 (⌥⌘T / Ctrl+Alt+T).
        ToggleStructurePanel,
        /// 심볼로 이동 (⌥⌘; / Ctrl+Alt+;).
        GoToSymbol,
        /// 클래스로 이동 (⌥⌘K / Ctrl+Alt+K).
        GoToClass,
        /// 헤더↔소스 전환 (⌥O / Alt+O).
        SwitchHeaderSource,
        /// 뒤로 이동 (⌘- / Ctrl+- / 마우스 4번 버튼).
        NavigateBack,
        /// 앞으로 이동 (⇧⌘- / Ctrl+Shift+- / 마우스 5번 버튼).
        NavigateForward,
        /// 찾기 도구 창 열고 닫기 (⌥3 / Alt+3).
        ToggleFindPanel,
        /// 매크로 무시 목록(`.ide/macros.txt`) 열기.
        OpenMacroRules,
        /// 솔루션 빌드 (⇧⌘B / Ctrl+Shift+B).
        BuildSolution,
        /// 현재 프로젝트 빌드 (⌘B / Ctrl+B).
        BuildCurrentProject,
        /// 솔루션 다시 빌드.
        RebuildSolution,
        /// 솔루션 정리.
        CleanSolution,
        /// 진행 중인 빌드 멈춤.
        CancelBuild,
        /// 빌드 도구 창 열고 닫기 (⌥0 / Alt+0).
        ToggleBuildPanel,
        /// 문제 도구 창 열고 닫기 (⌥6 / Alt+6).
        ToggleProblemsPanel,
        /// 다음 빌드 오류로 이동 (⌥PageDown / Alt+PageDown).
        NextBuildError,
        /// 이전 빌드 오류로 이동 (⌥PageUp / Alt+PageUp).
        PrevBuildError,
    ]
);

/// UI 안내 문구·툴팁·키 바인딩이 함께 참조하는 단축키 항목.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ShortcutId {
    SearchEverywhere,
    GoToFile,
    RecentFiles,
    ToggleProjectPanel,
    LocateCurrentFile,
    OpenProject,
    SaveFile,
    CloseTab,
    AddNote,
    FocusEditor,
    GoToDefinition,
    FindUsages,
    ShowUsages,
    ShowIncomingCalls,
    FileStructurePopup,
    ToggleStructurePanel,
    GoToSymbol,
    GoToClass,
    SwitchHeaderSource,
    NavigateBack,
    NavigateForward,
    ToggleFindPanel,
    BuildSolution,
    BuildCurrentProject,
    ToggleBuildPanel,
    ToggleProblemsPanel,
    NextBuildError,
    PrevBuildError,
}

/// 단축키 하나의 정의(표시 이름, macOS/Windows 표기, GPUI 키 바인딩 문자열).
#[derive(Debug, Clone, Copy)]
pub struct ShortcutSpec {
    pub id: ShortcutId,
    pub label: &'static str,
    pub mac_display: &'static str,
    pub win_display: &'static str,
    /// GPUI `KeyBinding` 문자열. 일반 바인딩이 없는 경우 `None`.
    pub mac_binding: Option<&'static str>,
    pub win_binding: Option<&'static str>,
    /// 보조 GPUI `KeyBinding` 문자열 (레이아웃 차이 `Shift+-` → `_`, macOS `⌘W` 관례 병행 등).
    pub mac_alt_binding: Option<&'static str>,
    pub win_alt_binding: Option<&'static str>,
}

/// 워크벤치 단축키 단일 출처 표 (docs/rider-keymap-check.md 기준).
pub const SHORTCUTS: &[ShortcutSpec] = &[
    ShortcutSpec {
        id: ShortcutId::SearchEverywhere,
        label: "어디서나 검색",
        mac_display: "⌥⌘J / ⇧ 두 번",
        win_display: "Ctrl+Alt+J / Shift 두 번",
        mac_binding: Some("cmd-alt-j"),
        win_binding: Some("ctrl-alt-j"),
        mac_alt_binding: None,
        win_alt_binding: None,
    },
    ShortcutSpec {
        id: ShortcutId::GoToFile,
        label: "파일로 이동",
        mac_display: "⌥⌘L",
        win_display: "Ctrl+Alt+L",
        mac_binding: Some("cmd-alt-l"),
        win_binding: Some("ctrl-alt-l"),
        mac_alt_binding: None,
        win_alt_binding: None,
    },
    ShortcutSpec {
        id: ShortcutId::RecentFiles,
        label: "최근 파일",
        mac_display: "⌘,",
        win_display: "Ctrl+,",
        mac_binding: Some("cmd-,"),
        win_binding: Some("ctrl-,"),
        mac_alt_binding: None,
        win_alt_binding: None,
    },
    ShortcutSpec {
        id: ShortcutId::ToggleProjectPanel,
        label: "탐색기 창",
        mac_display: "⌥1",
        win_display: "Alt+1",
        mac_binding: Some("alt-1"),
        win_binding: Some("alt-1"),
        mac_alt_binding: None,
        win_alt_binding: None,
    },
    ShortcutSpec {
        id: ShortcutId::LocateCurrentFile,
        label: "탐색기에서 현재 파일 찾기",
        mac_display: "⌥⇧L",
        win_display: "Alt+Shift+L",
        mac_binding: Some("alt-shift-l"),
        win_binding: Some("alt-shift-l"),
        mac_alt_binding: None,
        win_alt_binding: None,
    },
    ShortcutSpec {
        id: ShortcutId::OpenProject,
        label: "열기…",
        mac_display: "⌘O",
        win_display: "Ctrl+O",
        mac_binding: Some("cmd-o"),
        win_binding: Some("ctrl-o"),
        mac_alt_binding: None,
        win_alt_binding: None,
    },
    ShortcutSpec {
        id: ShortcutId::SaveFile,
        label: "저장",
        mac_display: "⌘S",
        win_display: "Ctrl+S",
        mac_binding: Some("cmd-s"),
        win_binding: Some("ctrl-s"),
        mac_alt_binding: None,
        win_alt_binding: None,
    },
    ShortcutSpec {
        id: ShortcutId::CloseTab,
        label: "탭 닫기",
        mac_display: "⌥⌘W / ⌘W",
        win_display: "Ctrl+Alt+W",
        mac_binding: Some("cmd-alt-w"),
        win_binding: Some("ctrl-alt-w"),
        // macOS는 관례인 ⌘W도 함께 유지하고, Windows의 Ctrl+F4는 제거한다.
        mac_alt_binding: Some("cmd-w"),
        win_alt_binding: None,
    },
    ShortcutSpec {
        id: ShortcutId::AddNote,
        label: "지시 추가",
        mac_display: "⇧⌘M",
        win_display: "Ctrl+Shift+M",
        mac_binding: Some("cmd-shift-m"),
        win_binding: Some("ctrl-shift-m"),
        mac_alt_binding: None,
        win_alt_binding: None,
    },
    ShortcutSpec {
        id: ShortcutId::FocusEditor,
        label: "에디터로 돌아가기",
        mac_display: "Esc",
        win_display: "Esc",
        mac_binding: Some("escape"),
        win_binding: Some("escape"),
        mac_alt_binding: None,
        win_alt_binding: None,
    },
    // 4단계 탐색 단축키 (docs/stage4-contract.md 5장: 사용자 Rider 구성 기준)
    ShortcutSpec {
        id: ShortcutId::GoToDefinition,
        label: "정의로 이동",
        mac_display: "F12",
        win_display: "F12",
        mac_binding: Some("f12"),
        win_binding: Some("f12"),
        mac_alt_binding: None,
        win_alt_binding: None,
    },
    ShortcutSpec {
        id: ShortcutId::FindUsages,
        label: "참조 찾기",
        mac_display: "⇧F12",
        win_display: "Shift+F12",
        mac_binding: Some("shift-f12"),
        win_binding: Some("shift-f12"),
        mac_alt_binding: None,
        win_alt_binding: None,
    },
    ShortcutSpec {
        id: ShortcutId::ShowUsages,
        label: "사용처 팝업",
        mac_display: "⇧⌥F",
        win_display: "Shift+Alt+F",
        mac_binding: Some("alt-shift-f"),
        win_binding: Some("alt-shift-f"),
        mac_alt_binding: None,
        win_alt_binding: None,
    },
    ShortcutSpec {
        id: ShortcutId::ShowIncomingCalls,
        label: "호출하는 곳",
        mac_display: "⌥⌘F",
        win_display: "Ctrl+Alt+F",
        mac_binding: Some("cmd-alt-f"),
        win_binding: Some("ctrl-alt-f"),
        mac_alt_binding: None,
        win_alt_binding: None,
    },
    ShortcutSpec {
        id: ShortcutId::FileStructurePopup,
        label: "파일 멤버로 이동",
        mac_display: "⌥\\",
        win_display: "Alt+\\",
        mac_binding: Some("alt-\\"),
        win_binding: Some("alt-\\"),
        mac_alt_binding: None,
        win_alt_binding: None,
    },
    ShortcutSpec {
        id: ShortcutId::ToggleStructurePanel,
        label: "구조 창",
        mac_display: "⌥⌘T",
        win_display: "Ctrl+Alt+T",
        mac_binding: Some("cmd-alt-t"),
        win_binding: Some("ctrl-alt-t"),
        mac_alt_binding: None,
        win_alt_binding: None,
    },
    ShortcutSpec {
        id: ShortcutId::GoToSymbol,
        label: "심볼로 이동",
        mac_display: "⌥⌘;",
        win_display: "Ctrl+Alt+;",
        mac_binding: Some("cmd-alt-;"),
        win_binding: Some("ctrl-alt-;"),
        mac_alt_binding: None,
        win_alt_binding: None,
    },
    ShortcutSpec {
        id: ShortcutId::GoToClass,
        label: "클래스로 이동",
        mac_display: "⌥⌘K",
        win_display: "Ctrl+Alt+K",
        mac_binding: Some("cmd-alt-k"),
        win_binding: Some("ctrl-alt-k"),
        mac_alt_binding: None,
        win_alt_binding: None,
    },
    ShortcutSpec {
        id: ShortcutId::SwitchHeaderSource,
        label: "헤더↔소스 전환",
        mac_display: "⌥O",
        win_display: "Alt+O",
        mac_binding: Some("alt-o"),
        win_binding: Some("alt-o"),
        mac_alt_binding: None,
        win_alt_binding: None,
    },
    ShortcutSpec {
        id: ShortcutId::NavigateBack,
        label: "뒤로",
        mac_display: "⌘-",
        win_display: "Ctrl+-",
        mac_binding: Some("cmd--"),
        win_binding: Some("ctrl--"),
        mac_alt_binding: None,
        win_alt_binding: None,
    },
    ShortcutSpec {
        id: ShortcutId::NavigateForward,
        label: "앞으로",
        mac_display: "⇧⌘-",
        win_display: "Ctrl+Shift+-",
        // GPUI는 macOS·Windows US 자판에서 Shift+-를 key="_"(shift=false)로 전달하므로 둘 다 등록한다.
        mac_binding: Some("cmd-_"),
        win_binding: Some("ctrl-_"),
        mac_alt_binding: Some("cmd-shift--"),
        win_alt_binding: Some("ctrl-shift--"),
    },
    ShortcutSpec {
        id: ShortcutId::ToggleFindPanel,
        label: "찾기 창",
        mac_display: "⌥3",
        win_display: "Alt+3",
        mac_binding: Some("alt-3"),
        win_binding: Some("alt-3"),
        mac_alt_binding: None,
        win_alt_binding: None,
    },
    // 5단계 빌드 단축키 (docs/stage5-contract.md 4장: 사용자 Rider 구성 기준)
    ShortcutSpec {
        id: ShortcutId::BuildSolution,
        label: "솔루션 빌드",
        mac_display: "⇧⌘B",
        win_display: "Ctrl+Shift+B",
        mac_binding: Some("cmd-shift-b"),
        win_binding: Some("ctrl-shift-b"),
        mac_alt_binding: None,
        win_alt_binding: None,
    },
    ShortcutSpec {
        id: ShortcutId::BuildCurrentProject,
        label: "현재 프로젝트 빌드",
        mac_display: "⌘B",
        win_display: "Ctrl+B",
        mac_binding: Some("cmd-b"),
        win_binding: Some("ctrl-b"),
        mac_alt_binding: None,
        win_alt_binding: None,
    },
    ShortcutSpec {
        id: ShortcutId::ToggleBuildPanel,
        label: "빌드 창",
        mac_display: "⌥0",
        win_display: "Alt+0",
        mac_binding: Some("alt-0"),
        win_binding: Some("alt-0"),
        mac_alt_binding: None,
        win_alt_binding: None,
    },
    ShortcutSpec {
        id: ShortcutId::ToggleProblemsPanel,
        label: "문제 창",
        mac_display: "⌥6",
        win_display: "Alt+6",
        mac_binding: Some("alt-6"),
        win_binding: Some("alt-6"),
        mac_alt_binding: None,
        win_alt_binding: None,
    },
    ShortcutSpec {
        id: ShortcutId::NextBuildError,
        label: "다음 오류",
        mac_display: "⌥PageDown",
        win_display: "Alt+PageDown",
        mac_binding: Some("alt-pagedown"),
        win_binding: Some("alt-pagedown"),
        mac_alt_binding: None,
        win_alt_binding: None,
    },
    ShortcutSpec {
        id: ShortcutId::PrevBuildError,
        label: "이전 오류",
        mac_display: "⌥PageUp",
        win_display: "Alt+PageUp",
        mac_binding: Some("alt-pageup"),
        win_binding: Some("alt-pageup"),
        mac_alt_binding: None,
        win_alt_binding: None,
    },
];

/// 빈 에디터 중앙에 안내할 대표 단축키 순서 (Rider 빈 화면 스타일).
pub const EMPTY_EDITOR_HINTS: &[ShortcutId] = &[
    ShortcutId::SearchEverywhere,
    ShortcutId::GoToFile,
    ShortcutId::GoToSymbol,
    ShortcutId::GoToClass,
    ShortcutId::RecentFiles,
    ShortcutId::ToggleProjectPanel,
    ShortcutId::OpenProject,
];

impl ShortcutSpec {
    /// 현재 OS에 맞는 표시 문자열.
    pub fn display(&self) -> &'static str {
        if cfg!(target_os = "macos") {
            self.mac_display
        } else {
            self.win_display
        }
    }

    /// 현재 OS에 맞는 주 GPUI 바인딩 문자열.
    pub fn binding(&self) -> Option<&'static str> {
        if cfg!(target_os = "macos") {
            self.mac_binding
        } else {
            self.win_binding
        }
    }

    /// 현재 OS에 맞는 보조 GPUI 바인딩 문자열.
    pub fn alt_binding(&self) -> Option<&'static str> {
        if cfg!(target_os = "macos") {
            self.mac_alt_binding
        } else {
            self.win_alt_binding
        }
    }
}

/// 단축키 ID로 정의를 찾는다.
pub fn spec(id: ShortcutId) -> &'static ShortcutSpec {
    SHORTCUTS
        .iter()
        .find(|s| s.id == id)
        .expect("ShortcutId가 SHORTCUTS 표에 없음")
}

/// 현재 OS에 맞는 단축키 표시 문자열 (예: `⌥⌘L`, `Ctrl+Alt+L`).
pub fn display(id: ShortcutId) -> &'static str {
    spec(id).display()
}

/// 툴팁에 쓸 `"이름 (단축키)"` 문자열을 만든다.
pub fn tooltip_with_shortcut(name: &str, id: ShortcutId) -> String {
    format!("{name} ({})", display(id))
}

fn make_binding(
    id: ShortcutId,
    keys: &'static str,
    ctx: Option<&'static str>,
) -> Option<KeyBinding> {
    Some(match id {
        ShortcutId::SearchEverywhere => KeyBinding::new(keys, SearchEverywhere, ctx),
        ShortcutId::GoToFile => KeyBinding::new(keys, GoToFile, ctx),
        ShortcutId::RecentFiles => KeyBinding::new(keys, RecentFiles, ctx),
        ShortcutId::ToggleProjectPanel => KeyBinding::new(keys, ToggleProjectPanel, ctx),
        ShortcutId::LocateCurrentFile => KeyBinding::new(keys, LocateCurrentFile, ctx),
        ShortcutId::OpenProject => KeyBinding::new(keys, OpenProject, ctx),
        ShortcutId::SaveFile => KeyBinding::new(keys, SaveFile, ctx),
        ShortcutId::CloseTab => KeyBinding::new(keys, CloseTab, ctx),
        ShortcutId::AddNote => KeyBinding::new(keys, AddNote, ctx),
        ShortcutId::FocusEditor => KeyBinding::new(keys, FocusEditor, ctx),
        ShortcutId::GoToDefinition => KeyBinding::new(keys, GoToDefinition, ctx),
        ShortcutId::FindUsages => KeyBinding::new(keys, FindUsages, ctx),
        ShortcutId::ShowUsages => KeyBinding::new(keys, ShowUsages, ctx),
        ShortcutId::ShowIncomingCalls => KeyBinding::new(keys, ShowIncomingCalls, ctx),
        ShortcutId::FileStructurePopup => KeyBinding::new(keys, FileStructurePopup, ctx),
        ShortcutId::ToggleStructurePanel => KeyBinding::new(keys, ToggleStructurePanel, ctx),
        ShortcutId::GoToSymbol => KeyBinding::new(keys, GoToSymbol, ctx),
        ShortcutId::GoToClass => KeyBinding::new(keys, GoToClass, ctx),
        ShortcutId::SwitchHeaderSource => KeyBinding::new(keys, SwitchHeaderSource, ctx),
        ShortcutId::NavigateBack => KeyBinding::new(keys, NavigateBack, ctx),
        ShortcutId::NavigateForward => KeyBinding::new(keys, NavigateForward, ctx),
        ShortcutId::ToggleFindPanel => KeyBinding::new(keys, ToggleFindPanel, ctx),
        ShortcutId::BuildSolution => KeyBinding::new(keys, BuildSolution, ctx),
        ShortcutId::BuildCurrentProject => KeyBinding::new(keys, BuildCurrentProject, ctx),
        ShortcutId::ToggleBuildPanel => KeyBinding::new(keys, ToggleBuildPanel, ctx),
        ShortcutId::ToggleProblemsPanel => KeyBinding::new(keys, ToggleProblemsPanel, ctx),
        ShortcutId::NextBuildError => KeyBinding::new(keys, NextBuildError, ctx),
        ShortcutId::PrevBuildError => KeyBinding::new(keys, PrevBuildError, ctx),
    })
}

/// 워크벤치 단축키를 GPUI에 등록한다. 앱 시작 시 한 번 부른다.
pub fn init(cx: &mut App) {
    let ctx = Some(WORKBENCH_CONTEXT);
    let mut bindings = Vec::new();
    for item in SHORTCUTS {
        if let Some(keys) = item.binding()
            && let Some(binding) = make_binding(item.id, keys, ctx)
        {
            bindings.push(binding);
        }
        if let Some(keys) = item.alt_binding()
            && let Some(binding) = make_binding(item.id, keys, ctx)
        {
            bindings.push(binding);
        }
    }
    cx.bind_keys(bindings);
}

/// 단독 Shift 한 번 누름으로 인정할 최대 시간.
const MAX_SHIFT_HOLD: Duration = Duration::from_millis(350);
/// 첫 Shift 뗌과 두 번째 Shift 누름 사이의 최대 간격.
const DOUBLE_SHIFT_GAP: Duration = Duration::from_millis(400);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ShiftPhase {
    Idle,
    FirstDown { at: Instant },
    FirstTapped { at: Instant },
    SecondDown { at: Instant },
}

/// 단독 `Shift` 두 번(어디서나 검색)을 감지하는 상태 머신.
///
/// - 다른 일반 키가 끼어들면(`on_keystroke`) 즉시 초기화해서 `Shift+A` 연속 입력과 구분한다.
/// - 한글 IME 조합 중(`is_composing == true`)에는 무시한다.
/// - Windows의 Shift 키 반복 이벤트(이미 눌린 상태에서 `shift_only` 재수신)도 안전하게 무시한다.
#[derive(Debug, Clone)]
pub struct DoubleShiftTracker {
    phase: ShiftPhase,
}

impl Default for DoubleShiftTracker {
    fn default() -> Self {
        Self::new()
    }
}

impl DoubleShiftTracker {
    pub fn new() -> Self {
        Self {
            phase: ShiftPhase::Idle,
        }
    }

    /// 일반 키 입력이 들어오면 단독 Shift 시퀀스를 취소한다.
    pub fn on_keystroke(&mut self) {
        self.phase = ShiftPhase::Idle;
    }

    /// 수식 키 상태 변화 시 호출. 단독 `Shift` 두 번이 완성되면 `true`를 돌려준다.
    pub fn on_modifiers_changed(
        &mut self,
        modifiers: Modifiers,
        is_composing: bool,
        now: Instant,
    ) -> bool {
        if is_composing {
            self.phase = ShiftPhase::Idle;
            return false;
        }

        let shift_only = modifiers.shift
            && !modifiers.control
            && !modifiers.alt
            && !modifiers.platform
            && !modifiers.function;
        let none_held = !modifiers.shift
            && !modifiers.control
            && !modifiers.alt
            && !modifiers.platform
            && !modifiers.function;

        if !shift_only && !none_held {
            self.phase = ShiftPhase::Idle;
            return false;
        }

        match (self.phase, shift_only) {
            (ShiftPhase::Idle, true) => {
                self.phase = ShiftPhase::FirstDown { at: now };
                false
            }
            // 키 반복 이벤트 무시
            (ShiftPhase::FirstDown { .. }, true) | (ShiftPhase::SecondDown { .. }, true) => false,
            (ShiftPhase::FirstDown { at }, false) => {
                if now.saturating_duration_since(at) <= MAX_SHIFT_HOLD {
                    self.phase = ShiftPhase::FirstTapped { at: now };
                } else {
                    self.phase = ShiftPhase::Idle;
                }
                false
            }
            (ShiftPhase::FirstTapped { at }, true) => {
                if now.saturating_duration_since(at) <= DOUBLE_SHIFT_GAP {
                    self.phase = ShiftPhase::SecondDown { at: now };
                } else {
                    self.phase = ShiftPhase::FirstDown { at: now };
                }
                false
            }
            (ShiftPhase::SecondDown { at }, false) => {
                self.phase = ShiftPhase::Idle;
                now.saturating_duration_since(at) <= MAX_SHIFT_HOLD
            }
            (ShiftPhase::Idle, false) | (ShiftPhase::FirstTapped { .. }, false) => {
                self.phase = ShiftPhase::Idle;
                false
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui_kit::Keystroke;

    fn shift() -> Modifiers {
        Modifiers {
            shift: true,
            ..Modifiers::none()
        }
    }

    #[test]
    fn all_binding_strings_parse_for_both_platforms() {
        for item in SHORTCUTS {
            for k in [
                item.mac_binding,
                item.win_binding,
                item.mac_alt_binding,
                item.win_alt_binding,
            ]
            .into_iter()
            .flatten()
            {
                Keystroke::parse(k).unwrap_or_else(|e| panic!("키 오류 ({k}): {e}"));
            }
        }
        // 4단계 특수 기호 조합(앞으로/뒤로/파일 멤버/심볼)이 기대한 key·modifiers로 해석되는지 검증한다.
        let back_mac = Keystroke::parse("cmd--").unwrap();
        assert!(back_mac.modifiers.platform && !back_mac.modifiers.shift);
        assert_eq!(back_mac.key, "-");

        let fwd_mac = Keystroke::parse("cmd-_").unwrap();
        assert!(fwd_mac.modifiers.platform && !fwd_mac.modifiers.shift);
        assert_eq!(fwd_mac.key, "_");

        let structure_key = Keystroke::parse("alt-\\").unwrap();
        assert!(structure_key.modifiers.alt);
        assert_eq!(structure_key.key, "\\");

        let sym_key = Keystroke::parse("cmd-alt-;").unwrap();
        assert!(sym_key.modifiers.platform && sym_key.modifiers.alt);
        assert_eq!(sym_key.key, ";");

        // Rider 맞춤 1단계 단축키가 양쪽 OS에서 중복 없이 기대한 키로 바인딩되는지 검증한다.
        let mut mac_seen = std::collections::HashSet::new();
        let mut win_seen = std::collections::HashSet::new();
        for item in SHORTCUTS {
            for k in [item.mac_binding, item.mac_alt_binding]
                .into_iter()
                .flatten()
            {
                assert!(mac_seen.insert(k), "macOS 단축키 중복: {k}");
                assert!(make_binding(item.id, k, Some(WORKBENCH_CONTEXT)).is_some());
            }
            for k in [item.win_binding, item.win_alt_binding]
                .into_iter()
                .flatten()
            {
                assert!(win_seen.insert(k), "Windows 단축키 중복: {k}");
                assert!(make_binding(item.id, k, Some(WORKBENCH_CONTEXT)).is_some());
            }
        }

        assert_eq!(spec(ShortcutId::GoToFile).mac_binding, Some("cmd-alt-l"));
        assert_eq!(spec(ShortcutId::GoToFile).win_binding, Some("ctrl-alt-l"));
        assert_eq!(
            spec(ShortcutId::ToggleProjectPanel).mac_binding,
            Some("alt-1")
        );
        assert_eq!(
            spec(ShortcutId::ToggleProjectPanel).win_binding,
            Some("alt-1")
        );
        assert_eq!(
            spec(ShortcutId::SearchEverywhere).mac_binding,
            Some("cmd-alt-j")
        );
        assert_eq!(
            spec(ShortcutId::SearchEverywhere).win_binding,
            Some("ctrl-alt-j")
        );
        assert_eq!(spec(ShortcutId::CloseTab).mac_binding, Some("cmd-alt-w"));
        assert_eq!(spec(ShortcutId::CloseTab).mac_alt_binding, Some("cmd-w"));
        assert_eq!(spec(ShortcutId::CloseTab).win_binding, Some("ctrl-alt-w"));
        assert_eq!(spec(ShortcutId::CloseTab).win_alt_binding, None);

        // 제거된 기존 1단계 바인딩이 남아 있지 않은지 확인한다.
        assert!(!mac_seen.contains("cmd-shift-t"));
        assert!(!win_seen.contains("ctrl-shift-t"));
        assert!(!win_seen.contains("ctrl-f4"));

        // 5단계 빌드 단축키 확인.
        assert_eq!(
            spec(ShortcutId::BuildSolution).mac_binding,
            Some("cmd-shift-b")
        );
        assert_eq!(
            spec(ShortcutId::BuildSolution).win_binding,
            Some("ctrl-shift-b")
        );
        assert_eq!(
            spec(ShortcutId::BuildCurrentProject).mac_binding,
            Some("cmd-b")
        );
        assert_eq!(
            spec(ShortcutId::BuildCurrentProject).win_binding,
            Some("ctrl-b")
        );
        assert_eq!(
            spec(ShortcutId::ToggleBuildPanel).mac_binding,
            Some("alt-0")
        );
        assert_eq!(
            spec(ShortcutId::ToggleProblemsPanel).mac_binding,
            Some("alt-6")
        );
        assert_eq!(
            spec(ShortcutId::NextBuildError).mac_binding,
            Some("alt-pagedown")
        );
        assert_eq!(
            spec(ShortcutId::PrevBuildError).mac_binding,
            Some("alt-pageup")
        );
    }

    #[test]
    fn double_shift_triggers_within_window() {
        let mut t = DoubleShiftTracker::new();
        let t0 = Instant::now();
        assert!(!t.on_modifiers_changed(shift(), false, t0));
        assert!(!t.on_modifiers_changed(Modifiers::none(), false, t0 + Duration::from_millis(60)));
        assert!(!t.on_modifiers_changed(shift(), false, t0 + Duration::from_millis(180)));
        assert!(t.on_modifiers_changed(Modifiers::none(), false, t0 + Duration::from_millis(240)));
        // 완료 후 초기화되어 다시 한 번만 눌러도 재발동하지 않아야 한다.
        assert!(!t.on_modifiers_changed(shift(), false, t0 + Duration::from_millis(280)));
        assert!(!t.on_modifiers_changed(Modifiers::none(), false, t0 + Duration::from_millis(320)));
    }

    #[test]
    fn keystroke_between_shifts_cancels_double_shift() {
        let mut t = DoubleShiftTracker::new();
        let t0 = Instant::now();
        // Shift+A 연속 입력은 어디서나 검색이 되면 안 된다.
        assert!(!t.on_modifiers_changed(shift(), false, t0));
        t.on_keystroke();
        assert!(!t.on_modifiers_changed(Modifiers::none(), false, t0 + Duration::from_millis(50)));
        assert!(!t.on_modifiers_changed(shift(), false, t0 + Duration::from_millis(120)));
        assert!(!t.on_modifiers_changed(Modifiers::none(), false, t0 + Duration::from_millis(170)));
    }

    #[test]
    fn ime_composing_suppresses_double_shift() {
        let mut t = DoubleShiftTracker::new();
        let t0 = Instant::now();
        assert!(!t.on_modifiers_changed(shift(), true, t0));
        assert!(!t.on_modifiers_changed(Modifiers::none(), true, t0 + Duration::from_millis(50)));
        assert!(!t.on_modifiers_changed(shift(), true, t0 + Duration::from_millis(120)));
        assert!(!t.on_modifiers_changed(Modifiers::none(), true, t0 + Duration::from_millis(170)));
    }

    #[test]
    fn slow_gap_or_long_hold_does_not_trigger() {
        let mut t = DoubleShiftTracker::new();
        let t0 = Instant::now();
        assert!(!t.on_modifiers_changed(shift(), false, t0));
        assert!(!t.on_modifiers_changed(Modifiers::none(), false, t0 + Duration::from_millis(50)));
        // 간격 초과 → 새 첫 번째 누름으로 전환됨
        assert!(!t.on_modifiers_changed(shift(), false, t0 + Duration::from_millis(600)));
        assert!(!t.on_modifiers_changed(Modifiers::none(), false, t0 + Duration::from_millis(660)));
        // 직후 바로 한 번 더 누르면 이제 두 번이 된다
        assert!(!t.on_modifiers_changed(shift(), false, t0 + Duration::from_millis(760)));
        assert!(t.on_modifiers_changed(Modifiers::none(), false, t0 + Duration::from_millis(810)));
    }

    #[test]
    fn windows_shift_key_repeat_is_ignored() {
        let mut t = DoubleShiftTracker::new();
        let t0 = Instant::now();
        assert!(!t.on_modifiers_changed(shift(), false, t0));
        assert!(!t.on_modifiers_changed(shift(), false, t0 + Duration::from_millis(30)));
        assert!(!t.on_modifiers_changed(Modifiers::none(), false, t0 + Duration::from_millis(60)));
        assert!(!t.on_modifiers_changed(shift(), false, t0 + Duration::from_millis(150)));
        assert!(!t.on_modifiers_changed(shift(), false, t0 + Duration::from_millis(180)));
        assert!(t.on_modifiers_changed(Modifiers::none(), false, t0 + Duration::from_millis(210)));
    }
}
