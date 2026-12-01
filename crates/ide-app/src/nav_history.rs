//! 코드 탐색 위치 기록 (뒤로 `⌘-`/`Ctrl+-`, 앞으로 `⇧⌘-`/`Ctrl+Shift+-`, 마우스 4·5번 버튼).
//!
//! 정의로 이동, 참조 이동, 헤더↔소스 전환, 파일 구조·심볼 이동 등으로 옮겨 다닌 위치를 쌓아 두고
//! 사용자가 직전 위치로 빠르게 돌아올 수 있게 한다 (docs/stage4-contract.md 4장 8번).

use std::path::PathBuf;

/// 기록 최대 개수.
const MAX_HISTORY_ENTRIES: usize = 100;

/// 파일 안 커서 위치 (줄 1부터, 열 0부터 UTF-8 바이트).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NavLocation {
    /// 파일 절대 경로.
    pub path: PathBuf,
    /// 1-based 줄 번호.
    pub line: u32,
    /// 0-based UTF-8 바이트 열.
    pub col: u32,
}

impl NavLocation {
    pub fn new(path: PathBuf, line: u32, col: u32) -> Self {
        Self {
            path,
            line: line.max(1),
            col,
        }
    }

    /// 같은 파일의 같은 줄이면 중복 위치로 간주한다.
    fn same_spot(&self, other: &Self) -> bool {
        self.path == other.path && self.line == other.line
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
    /// 같은 파일의 같은 줄 이동이면 기록하지 않는다.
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
        NavLocation::new(PathBuf::from(file), line, 0)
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
    fn new_jump_clears_forward_and_skips_same_line_duplicates() {
        let mut h = NavHistory::new();
        let a = loc("/p/A.cpp", 10);
        let b = loc("/p/B.cpp", 20);
        let d = loc("/p/D.cpp", 40);

        // 같은 줄 이동은 무시된다.
        h.record_jump(
            a.clone(),
            &NavLocation::new(PathBuf::from("/p/A.cpp"), 10, 8),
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
