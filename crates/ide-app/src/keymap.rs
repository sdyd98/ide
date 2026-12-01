//! Rider의 Visual Studio 키맵 (docs/plan.md 3-8, docs/decisions.md).
//!
//! 화면에 보여 주는 단축키 안내 문구와 실제 GPUI 키 바인딩을 이 파일 한 곳에서 만든다.
//! macOS는 Windows Visual Studio 키맵에서 `Ctrl → ⌘`, `Alt → ⌥`로만 바꾼 규칙을 따른다.

use std::time::{Duration, Instant};

use gpui_kit::{App, KeyBinding, Modifiers, actions};

/// 워크벤치 전역 단축키가 동작하는 키 컨텍스트.
pub const WORKBENCH_CONTEXT: &str = "Workbench";

actions!(
    ide,
    [
        /// 어디서나 검색 (⇧ 두 번). 1단계에서는 파일 검색을 연다.
        SearchEverywhere,
        /// 파일로 이동 (⇧⌘T / Ctrl+Shift+T).
        GoToFile,
        /// 최근 파일 (⌘, / Ctrl+,).
        RecentFiles,
        /// 프로젝트(탐색기) 도구 창 열고 닫기 (⌥⌘L / Ctrl+Alt+L).
        ToggleProjectPanel,
        /// 탐색기에서 현재 열린 파일 위치 찾기 (⌥⇧L / Alt+Shift+L).
        LocateCurrentFile,
        /// 프로젝트 폴더 열기 (⌘O / Ctrl+O).
        OpenProject,
        /// 현재 열린 파일 저장 (⌘S / Ctrl+S).
        SaveFile,
        /// 현재 탭 닫기 (⌘W / Ctrl+F4).
        CloseTab,
        /// 선택 줄에 지시 메모 추가 (⇧⌘M / Ctrl+Shift+M).
        AddNote,
        /// 팝업 닫기 / 에디터로 포커스 복귀 (Esc).
        FocusEditor,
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
}

/// 단축키 하나의 정의(표시 이름, macOS/Windows 표기, GPUI 키 바인딩 문자열).
#[derive(Debug, Clone, Copy)]
pub struct ShortcutSpec {
    pub id: ShortcutId,
    pub label: &'static str,
    pub mac_display: &'static str,
    pub win_display: &'static str,
    /// GPUI `KeyBinding` 문자열. 단독 `Shift` 두 번처럼 일반 바인딩이 아닌 경우 `None`.
    pub mac_binding: Option<&'static str>,
    pub win_binding: Option<&'static str>,
}

/// 1단계 단축키 단일 출처 표.
pub const SHORTCUTS: &[ShortcutSpec] = &[
    ShortcutSpec {
        id: ShortcutId::SearchEverywhere,
        label: "어디서나 검색",
        mac_display: "⇧ 두 번",
        win_display: "Shift 두 번",
        mac_binding: None,
        win_binding: None,
    },
    ShortcutSpec {
        id: ShortcutId::GoToFile,
        label: "파일로 이동",
        mac_display: "⇧⌘T",
        win_display: "Ctrl+Shift+T",
        mac_binding: Some("cmd-shift-t"),
        win_binding: Some("ctrl-shift-t"),
    },
    ShortcutSpec {
        id: ShortcutId::RecentFiles,
        label: "최근 파일",
        mac_display: "⌘,",
        win_display: "Ctrl+,",
        mac_binding: Some("cmd-,"),
        win_binding: Some("ctrl-,"),
    },
    ShortcutSpec {
        id: ShortcutId::ToggleProjectPanel,
        label: "탐색기 창",
        mac_display: "⌥⌘L",
        win_display: "Ctrl+Alt+L",
        mac_binding: Some("cmd-alt-l"),
        win_binding: Some("ctrl-alt-l"),
    },
    ShortcutSpec {
        id: ShortcutId::LocateCurrentFile,
        label: "탐색기에서 현재 파일 찾기",
        mac_display: "⌥⇧L",
        win_display: "Alt+Shift+L",
        mac_binding: Some("alt-shift-l"),
        win_binding: Some("alt-shift-l"),
    },
    ShortcutSpec {
        id: ShortcutId::OpenProject,
        label: "프로젝트 열기",
        mac_display: "⌘O",
        win_display: "Ctrl+O",
        mac_binding: Some("cmd-o"),
        win_binding: Some("ctrl-o"),
    },
    ShortcutSpec {
        id: ShortcutId::SaveFile,
        label: "저장",
        mac_display: "⌘S",
        win_display: "Ctrl+S",
        mac_binding: Some("cmd-s"),
        win_binding: Some("ctrl-s"),
    },
    ShortcutSpec {
        id: ShortcutId::CloseTab,
        label: "탭 닫기",
        mac_display: "⌘W",
        win_display: "Ctrl+F4",
        mac_binding: Some("cmd-w"),
        win_binding: Some("ctrl-f4"),
    },
    ShortcutSpec {
        id: ShortcutId::AddNote,
        label: "지시 추가",
        mac_display: "⇧⌘M",
        win_display: "Ctrl+Shift+M",
        mac_binding: Some("cmd-shift-m"),
        win_binding: Some("ctrl-shift-m"),
    },
    ShortcutSpec {
        id: ShortcutId::FocusEditor,
        label: "에디터로 돌아가기",
        mac_display: "Esc",
        win_display: "Esc",
        mac_binding: Some("escape"),
        win_binding: Some("escape"),
    },
];

/// 빈 에디터 중앙에 안내할 대표 단축키 순서 (Rider 빈 화면 스타일).
pub const EMPTY_EDITOR_HINTS: &[ShortcutId] = &[
    ShortcutId::SearchEverywhere,
    ShortcutId::GoToFile,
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

    /// 현재 OS에 맞는 GPUI 바인딩 문자열.
    pub fn binding(&self) -> Option<&'static str> {
        if cfg!(target_os = "macos") {
            self.mac_binding
        } else {
            self.win_binding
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

/// 현재 OS에 맞는 단축키 표시 문자열 (예: `⇧⌘T`, `Ctrl+Shift+T`).
pub fn display(id: ShortcutId) -> &'static str {
    spec(id).display()
}

/// 툴팁에 쓸 `"이름 (단축키)"` 문자열을 만든다.
pub fn tooltip_with_shortcut(name: &str, id: ShortcutId) -> String {
    format!("{name} ({})", display(id))
}

/// 워크벤치 단축키를 GPUI에 등록한다. 앱 시작 시 한 번 부른다.
pub fn init(cx: &mut App) {
    let ctx = Some(WORKBENCH_CONTEXT);
    let mut bindings = Vec::new();
    for item in SHORTCUTS {
        let Some(keys) = item.binding() else {
            continue;
        };
        let binding = match item.id {
            ShortcutId::SearchEverywhere => continue,
            ShortcutId::GoToFile => KeyBinding::new(keys, GoToFile, ctx),
            ShortcutId::RecentFiles => KeyBinding::new(keys, RecentFiles, ctx),
            ShortcutId::ToggleProjectPanel => KeyBinding::new(keys, ToggleProjectPanel, ctx),
            ShortcutId::LocateCurrentFile => KeyBinding::new(keys, LocateCurrentFile, ctx),
            ShortcutId::OpenProject => KeyBinding::new(keys, OpenProject, ctx),
            ShortcutId::SaveFile => KeyBinding::new(keys, SaveFile, ctx),
            ShortcutId::CloseTab => KeyBinding::new(keys, CloseTab, ctx),
            ShortcutId::AddNote => KeyBinding::new(keys, AddNote, ctx),
            ShortcutId::FocusEditor => KeyBinding::new(keys, FocusEditor, ctx),
        };
        bindings.push(binding);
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
            if let Some(k) = item.mac_binding {
                Keystroke::parse(k).unwrap_or_else(|e| panic!("macOS 키 오류 ({k}): {e}"));
            }
            if let Some(k) = item.win_binding {
                Keystroke::parse(k).unwrap_or_else(|e| panic!("Windows 키 오류 ({k}): {e}"));
            }
        }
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
