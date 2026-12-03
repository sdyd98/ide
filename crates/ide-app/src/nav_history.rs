use std::path::PathBuf;

use crate::changes_panel::normalize_rel_path;

const MAX_HISTORY_ENTRIES: usize = 100;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NavLocation {
    File { path: PathBuf, line: u32, col: u32 },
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

    pub fn clear(&mut self) {
        self.back.clear();
        self.forward.clear();
    }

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

        h.record_jump(prev_h.clone(), &player_diff);
        h.record_jump(player_diff.clone(), &player_edit);

        assert_eq!(
            h.go_back(Some(player_edit.clone())),
            Some(player_diff.clone())
        );
        assert_eq!(h.go_back(Some(player_diff.clone())), Some(prev_h.clone()));
        assert_eq!(h.go_forward(Some(prev_h)), Some(player_diff.clone()));
        assert_eq!(h.go_forward(Some(player_diff)), Some(player_edit));
    }

    #[test]
    fn new_jump_clears_forward_and_skips_same_line_duplicates() {
        let mut h = NavHistory::new();
        let a = loc("/p/A.cpp", 10);
        let b = loc("/p/B.cpp", 20);
        let d = loc("/p/D.cpp", 40);

        h.record_jump(
            a.clone(),
            &NavLocation::file(PathBuf::from("/p/A.cpp"), 10, 8),
        );
        assert!(!h.can_go_back());

        h.record_jump(a.clone(), &b);
        assert_eq!(h.go_back(Some(b.clone())), Some(a.clone()));
        assert!(h.can_go_forward());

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
