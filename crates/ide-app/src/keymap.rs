use std::time::{Duration, Instant};

use gpui_kit::{App, KeyBinding, Modifiers, actions};

pub const WORKBENCH_CONTEXT: &str = "Workbench";

actions!(
    ide,
    [
        SearchEverywhere,
        GoToFile,
        RecentFiles,
        ToggleProjectPanel,
        LocateCurrentFile,
        OpenProject,
        OpenFolder,
        SaveFile,
        CloseTab,
        FocusEditor,
        GoToDefinition,
        FindUsages,
        ShowUsages,
        ShowIncomingCalls,
        ShowOutgoingCalls,
        FileStructurePopup,
        ToggleStructurePanel,
        GoToSymbol,
        GoToClass,
        SwitchHeaderSource,
        NavigateBack,
        NavigateForward,
        ToggleFindPanel,
        OpenMacroRules,
        BuildSolution,
        BuildCurrentProject,
        RebuildSolution,
        CleanSolution,
        CancelBuild,
        ToggleBuildPanel,
        ToggleProblemsPanel,
        NextBuildError,
        PrevBuildError,
        ToggleVimMode,
    ]
);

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

#[derive(Debug, Clone, Copy)]
pub struct ShortcutSpec {
    pub id: ShortcutId,
    pub label: &'static str,
    pub mac_display: &'static str,
    pub win_display: &'static str,
    pub mac_binding: Option<&'static str>,
    pub win_binding: Option<&'static str>,
    pub mac_alt_binding: Option<&'static str>,
    pub win_alt_binding: Option<&'static str>,
}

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
        mac_alt_binding: Some("cmd-w"),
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
    pub fn display(&self) -> &'static str {
        if cfg!(target_os = "macos") {
            self.mac_display
        } else {
            self.win_display
        }
    }

    pub fn binding(&self) -> Option<&'static str> {
        if cfg!(target_os = "macos") {
            self.mac_binding
        } else {
            self.win_binding
        }
    }

    pub fn alt_binding(&self) -> Option<&'static str> {
        if cfg!(target_os = "macos") {
            self.mac_alt_binding
        } else {
            self.win_alt_binding
        }
    }
}

pub fn spec(id: ShortcutId) -> &'static ShortcutSpec {
    SHORTCUTS
        .iter()
        .find(|s| s.id == id)
        .expect("ShortcutId가 SHORTCUTS 표에 없음")
}

pub fn display(id: ShortcutId) -> &'static str {
    spec(id).display()
}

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

const MAX_SHIFT_HOLD: Duration = Duration::from_millis(350);
const DOUBLE_SHIFT_GAP: Duration = Duration::from_millis(400);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ShiftPhase {
    Idle,
    FirstDown { at: Instant },
    FirstTapped { at: Instant },
    SecondDown { at: Instant },
}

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

    pub fn on_keystroke(&mut self) {
        self.phase = ShiftPhase::Idle;
    }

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

        assert!(!mac_seen.contains("cmd-shift-t"));
        assert!(!win_seen.contains("ctrl-shift-t"));
        assert!(!win_seen.contains("ctrl-f4"));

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
        assert!(!t.on_modifiers_changed(shift(), false, t0 + Duration::from_millis(280)));
        assert!(!t.on_modifiers_changed(Modifiers::none(), false, t0 + Duration::from_millis(320)));
    }

    #[test]
    fn keystroke_between_shifts_cancels_double_shift() {
        let mut t = DoubleShiftTracker::new();
        let t0 = Instant::now();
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
        assert!(!t.on_modifiers_changed(shift(), false, t0 + Duration::from_millis(600)));
        assert!(!t.on_modifiers_changed(Modifiers::none(), false, t0 + Duration::from_millis(660)));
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
