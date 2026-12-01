//! 코드 탐색 위치 기록 (뒤로 `⌘-`/`Ctrl+-`, 앞으로 `⇧⌘-`/`Ctrl+Shift+-`, 마우스 4·5번 버튼).
//!
//! 일반 편집 탭의 파일·줄 위치뿐 아니라 비교 탭(Diff)에서 출발한 이동("바뀐 함수" 칩 클릭,
//! 줄 클릭 등)까지 함께 기록해 직전 비교 탭이나 코드 위치로 자연스럽게 오갈 수 있다
//! (docs/stage4-contract.md 4장 8번, docs/review-stage4-ui-claude.md 2번).

use std::path::PathBuf;

use crate::changes_panel::normalize_rel_path;

/// 기록 최대 개수.
const MAX_HISTORY_ENTRIES: usize = 100;

/// 탐색 기록 한 지점 (일반 편집 탭의 줄·열 또는 비교 탭).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NavLocation {
    /// 일반 편집 탭의 파일 커서 위치 (줄 1부터, 열 0부터 UTF-8 바이트).
    File {
        /// 파일 절대 경로.
        path: PathBuf,
        /// 1-based 줄 번호.
        line: u32,
        /// 0-based UTF-8 바이트 열.
        col: u32,
    },
    /// 비교 탭 (프로젝트 기준 상대 경로).
    Diff { relative_path: PathBuf },
}

impl NavLocation {
    pub fn file(path: PathBuf, line: u32, col: u32) -> Self {
        Self::File {
            path,
            line: line.max(1),
            col,
        }
    }

    pub fn diff(relative_path: PathBuf) -> Self {
        Self::Diff { relative_path }
    }

    /// 같은 탭의 같은 지점이면 중복 위치로 간주한다.
    /// 같은 파일이라도 비교 탭과 편집 탭은 서로 다른 지점이다.
    fn same_spot(&self, other: &Self) -> bool {
        match (self, other) {
            (
                Self::File {
                    path: a, line: l1, ..
                },
                Self::File {
                    path: b, line: l2, ..
                },
            ) => a == b && l1 == l2,
            (Self::Diff { relative_path: a }, Self::Diff { relative_path: b }) => {
                normalize_rel_path(a) == normalize_rel_path(b)
            }
            _ => false,
        }
    }
}

/// 뒤로/앞으로 이동 스택.
#[derive(Debug, Default)]
pub struct NavHistory {
    back: Vec<NavLocation>,
    forward: Vec<NavLocation>,
}

impl NavHistory {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn can_go_back(&self) -> bool {
        !self.back.is_empty()
    }

    pub fn can_go_forward(&self) -> bool {
        !self.forward.is_empty()
    }

    /// 프로젝트를 새로 열었을 때 기록을 비운다.
    pub fn clear(&mut self) {
        self.back.clear();
        self.forward.clear();
    }

    /// `from`에서 `to`로 탐색 이동할 때 출발 위치를 뒤로 스택에 기록한다.
    /// 같은 탭의 같은 줄 이동이면 기록하지 않는다.
    pub fn record_jump(&mut self, from: NavLocation, to: &NavLocation) {
        if from.same_spot(to) {
            return;
        }
        if self.back.last().is_some_and(|last| last.same_spot(&from)) {
            self.forward.clear();
            return;
        }
        self.back.push(from);
        if self.back.len() > MAX_HISTORY_ENTRIES {
            let overflow = self.back.len() - MAX_HISTORY_ENTRIES;
            self.back.drain(..overflow);
        }
        self.forward.clear();
    }

    /// 뒤로 이동. 현재 위치를 앞으로 스택에 넣고 돌아갈 위치를 돌려준다.
    pub fn go_back(&mut self, current: Option<NavLocation>) -> Option<NavLocation> {
        let mut target = None;
        while let Some(candidate) = self.back.pop() {
            if current.as_ref().is_some_and(|c| c.same_spot(&candidate)) {
                continue;
            }
            target = Some(candidate);
            break;
        }
        let target = target?;
        if let Some(cur) = current
            && !self.forward.last().is_some_and(|last| last.same_spot(&cur))
        {
            self.forward.push(cur);
            if self.forward.len() > MAX_HISTORY_ENTRIES {
                let overflow = self.forward.len() - MAX_HISTORY_ENTRIES;
                self.forward.drain(..overflow);
            }
        }
        Some(target)
    }

    /// 앞으로 이동. 현재 위치를 뒤로 스택에 넣고 다시 갈 위치를 돌려준다.
    pub fn go_forward(&mut self, current: Option<NavLocation>) -> Option<NavLocation> {
        let mut target = None;
        while let Some(candidate) = self.forward.pop() {
            if current.as_ref().is_some_and(|c| c.same_spot(&candidate)) {
                continue;
            }
            target = Some(candidate);
            break;
        }
        let target = target?;
        if let Some(cur) = current
            && !self.back.last().is_some_and(|last| last.same_spot(&cur))
        {
            self.back.push(cur);
            if self.back.len() > MAX_HISTORY_ENTRIES {
                let overflow = self.back.len() - MAX_HISTORY_ENTRIES;
                self.back.drain(..overflow);
            }
        }
        Some(target)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn loc(file: &str, line: u32) -> NavLocation {
        NavLocation::file(PathBuf::from(file), line, 0)
    }

    #[test]
    fn back_and_forward_round_trip() {
        let mut h = NavHistory::new();
        assert!(!h.can_go_back());
        assert!(!h.can_go_forward());

        let a = loc("/p/A.cpp", 10);
        let b = loc("/p/B.h", 25);
        let c = loc("/p/B.cpp", 80);

        h.record_jump(a.clone(), &b);
        h.record_jump(b.clone(), &c);
        assert!(h.can_go_back());
        assert!(!h.can_go_forward());

        assert_eq!(h.go_back(Some(c.clone())), Some(b.clone()));
        assert!(h.can_go_forward());
        assert_eq!(h.go_back(Some(b.clone())), Some(a.clone()));
        assert!(!h.can_go_back());
        assert_eq!(h.go_back(Some(a.clone())), None);

        assert_eq!(h.go_forward(Some(a.clone())), Some(b.clone()));
        assert_eq!(h.go_forward(Some(b.clone())), Some(c.clone()));
        assert!(!h.can_go_forward());
    }

    #[test]
    fn records_diff_tab_departures_and_returns_to_diff_on_back() {
        let mut h = NavHistory::new();
        let prev_h = loc("/p/src/net/PacketHandler.h", 14);
        let player_diff = NavLocation::diff(PathBuf::from("src/game/Player.cpp"));
        let player_edit = loc("/p/src/game/Player.cpp", 24);

        // PacketHandler.h → Player.cpp 비교 탭 → 바뀐 함수 칩으로 Player.cpp:24 편집 탭 이동
        h.record_jump(prev_h.clone(), &player_diff);
        h.record_jump(player_diff.clone(), &player_edit);

        // 뒤로: Player.cpp 비교 탭으로 복귀 (PacketHandler.h로 건너뛰지 않음)
        assert_eq!(
            h.go_back(Some(player_edit.clone())),
            Some(player_diff.clone())
        );
        // 한 번 더 뒤로: PacketHandler.h로 복귀
        assert_eq!(h.go_back(Some(player_diff.clone())), Some(prev_h.clone()));
        // 앞으로: 비교 탭 → 편집 탭 순서 복원
        assert_eq!(h.go_forward(Some(prev_h)), Some(player_diff.clone()));
        assert_eq!(h.go_forward(Some(player_diff)), Some(player_edit));
    }

    #[test]
    fn new_jump_clears_forward_and_skips_same_line_duplicates() {
        let mut h = NavHistory::new();
        let a = loc("/p/A.cpp", 10);
        let b = loc("/p/B.cpp", 20);
        let d = loc("/p/D.cpp", 40);

        // 같은 줄 이동은 무시된다.
        h.record_jump(
            a.clone(),
            &NavLocation::file(PathBuf::from("/p/A.cpp"), 10, 8),
        );
        assert!(!h.can_go_back());

        h.record_jump(a.clone(), &b);
        assert_eq!(h.go_back(Some(b.clone())), Some(a.clone()));
        assert!(h.can_go_forward());

        // 새 점프 시 앞으로 스택이 비워진다.
        h.record_jump(a.clone(), &d);
        assert!(!h.can_go_forward());
        assert_eq!(h.go_back(Some(d)), Some(a));
    }

    #[test]
    fn caps_history_size() {
        let mut h = NavHistory::new();
        for i in 1..=150u32 {
            h.record_jump(loc("/p/A.cpp", i), &loc("/p/A.cpp", i + 1));
        }
        let mut count = 0;
        let mut cur = loc("/p/A.cpp", 151);
        while let Some(prev) = h.go_back(Some(cur)) {
            count += 1;
            cur = prev;
        }
        assert_eq!(count, MAX_HISTORY_ENTRIES);
    }
}
