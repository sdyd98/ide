//! 6단계 정밀 탐색(clangd) 화면 상태·표시 보조 모듈 (`docs/stage6-contract.md` 4장).
//!
//! - 상태 줄 표시 문구·색·툴팁·클릭 가능 여부 계산
//! - 못 찾은 생성 헤더(`MissingIncludes`) 배너 표시·닫기 기억 관리
//! - 참조·호출 결과 상위 파일 미리 열기(`prefetch`) 목록 추출

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

use ide_core::clangd::{Calls, ClangdBinary, DOWNLOAD_MB};
use ide_core::compdb::CdbReport;
use ide_core::symbols::Usages;

use crate::changes_panel::normalize_rel_path;
use crate::theme::{INFO, MUTED, SUCCESS, WARNING};

/// 정밀 탐색(clangd) 현재 상태.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ClangdPhase {
    /// 프로젝트가 열려 있지 않음.
    NoProject,
    /// 설정(`clangd.json`)에서 꺼 둠.
    Disabled,
    /// 이 PC에서 `clangd` 실행 파일을 찾지 못함.
    MissingBinary,
    /// Windows에서 `clangd` 내려받는 중.
    Downloading { downloaded: u64, total: u64 },
    /// 컴파일 명령 생성 또는 `clangd` 초기화(`Ready` 수신) 대기 중.
    Starting,
    /// 배경 색인 진행 중 (`ClangdEvent::Indexing`).
    Indexing { done: u32, total: u32 },
    /// 배경 색인까지 끝남 (`ClangdEvent::Indexed`).
    Ready,
    /// 죽은 뒤 엔진이 자동 재시작 중 (`Crashed { restarting: true }`).
    Restarting,
    /// 컴파일 명령 생성 실패, 시작 실패, 또는 재시작 포기 (`Crashed { restarting: false }`).
    Failed(String),
}

impl ClangdPhase {
    /// `Clangd` 프로세스가 살아 있거나 곧 준비될 상태라 15초 질문(참조·호출)을 보낼 수 있는지 여부.
    pub fn is_active(&self) -> bool {
        matches!(
            self,
            ClangdPhase::Starting
                | ClangdPhase::Indexing { .. }
                | ClangdPhase::Ready
                | ClangdPhase::Restarting
        )
    }

    /// 상태 줄 클릭 시 이유와 재시작/받기 팝오버를 열어야 하는 "꺼짐" 상태인지 여부.
    pub fn is_off_clickable(&self) -> bool {
        matches!(
            self,
            ClangdPhase::Disabled | ClangdPhase::MissingBinary | ClangdPhase::Failed(_)
        )
    }
}

/// 상태 줄에 그릴 정밀 탐색 요약 스냅샷.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StatusBarView {
    pub label: String,
    pub color: u32,
    pub spinning: bool,
    pub clickable: bool,
    pub show_download_button: bool,
    pub tooltip: String,
}

/// 현재 상태·바이너리·컴파일 명령 보고서를 바탕으로 상태 줄 표시 스냅샷을 만든다.
pub fn status_bar_view(
    phase: &ClangdPhase,
    binary: Option<&ClangdBinary>,
    cdb: Option<&CdbReport>,
    can_download: bool,
) -> Option<StatusBarView> {
    let meta = format_meta_lines(binary, cdb);

    match phase {
        ClangdPhase::NoProject => None,
        ClangdPhase::Starting => Some(StatusBarView {
            label: "정밀 탐색 준비 중".to_string(),
            color: INFO,
            spinning: true,
            clickable: false,
            show_download_button: false,
            tooltip: join_tooltip("정밀 탐색을 준비하고 있어요", &meta),
        }),
        ClangdPhase::Indexing { done, total } => {
            let label = match (*done as u64)
                .saturating_mul(100)
                .checked_div(*total as u64)
            {
                Some(pct) => format!("색인 중 {}%", pct.min(100)),
                None => "색인 중…".to_string(),
            };
            let head = if *total > 0 {
                format!("정밀 탐색 배경 색인 중 ({done}/{total})")
            } else {
                "정밀 탐색 배경 색인 중".to_string()
            };
            Some(StatusBarView {
                label,
                color: INFO,
                spinning: true,
                clickable: false,
                show_download_button: false,
                tooltip: join_tooltip(&head, &meta),
            })
        }
        ClangdPhase::Ready => Some(StatusBarView {
            label: "정밀 탐색".to_string(),
            color: SUCCESS,
            spinning: false,
            clickable: false,
            show_download_button: false,
            tooltip: if meta.is_empty() {
                "정밀 탐색이 켜져 있어요".to_string()
            } else {
                meta.join("\n")
            },
        }),
        ClangdPhase::Restarting => Some(StatusBarView {
            label: "정밀 탐색 다시 시작 중".to_string(),
            color: WARNING,
            spinning: true,
            clickable: false,
            show_download_button: false,
            tooltip: join_tooltip("clangd가 멈춰 자동으로 다시 띄우는 중이에요", &meta),
        }),
        ClangdPhase::Downloading { downloaded, total } => {
            let label = match downloaded.saturating_mul(100).checked_div(*total) {
                Some(pct) => format!("clangd 받는 중 {}%", pct.min(100)),
                None => "clangd 받는 중…".to_string(),
            };
            Some(StatusBarView {
                label,
                color: INFO,
                spinning: true,
                clickable: false,
                show_download_button: false,
                tooltip: format!("clangd를 내려받는 중이에요 (약 {DOWNLOAD_MB} MB)"),
            })
        }
        ClangdPhase::MissingBinary => {
            let tip = if can_download {
                format!(
                    "clangd를 찾지 못했어요. 눌러서 받거나(약 {DOWNLOAD_MB} MB) 경로를 지정해 주세요"
                )
            } else {
                "clangd를 찾지 못했어요. 눌러서 설치 안내를 보거나 경로를 지정해 주세요".to_string()
            };
            Some(StatusBarView {
                label: "정밀 탐색 꺼짐: clangd 없음".to_string(),
                color: WARNING,
                spinning: false,
                clickable: true,
                show_download_button: can_download,
                tooltip: tip,
            })
        }
        ClangdPhase::Disabled => Some(StatusBarView {
            label: "정밀 탐색 꺼짐".to_string(),
            color: MUTED,
            spinning: false,
            clickable: true,
            show_download_button: false,
            tooltip: "설정에서 정밀 탐색을 꺼 두었어요 (눌러서 다시 켜기)".to_string(),
        }),
        ClangdPhase::Failed(reason) => Some(StatusBarView {
            label: "정밀 탐색 꺼짐".to_string(),
            color: WARNING,
            spinning: false,
            clickable: true,
            show_download_button: false,
            tooltip: join_tooltip(
                &format!("정밀 탐색 꺼짐: {reason} (눌러서 다시 시작)"),
                &meta,
            ),
        }),
    }
}

/// 상태 줄 툴팁용 메타 줄(clangd 버전, 컴파일 명령 출처·파일 수, 실패한 프로젝트).
fn format_meta_lines(binary: Option<&ClangdBinary>, cdb: Option<&CdbReport>) -> Vec<String> {
    let mut lines = Vec::new();
    if let Some(bin) = binary {
        let ver = bin.version.trim();
        if !ver.is_empty() {
            lines.push(format!("clangd: {ver}"));
        }
    }
    if let Some(report) = cdb {
        lines.push(format!(
            "컴파일 명령: {} ({}개 파일)",
            report.source.label(),
            report.file_count
        ));
        if !report.failed_projects.is_empty() {
            let names: Vec<&str> = report
                .failed_projects
                .iter()
                .map(|(name, _)| name.as_str())
                .collect();
            lines.push(format!("명령 실패: {}", names.join(", ")));
        }
    }
    lines
}

fn join_tooltip(head: &str, meta: &[String]) -> String {
    if meta.is_empty() {
        head.to_string()
    } else {
        format!("{head}\n{}", meta.join("\n"))
    }
}

/// `CdbReport.failed_projects`가 있을 때 알림 영역에 띄울 한 줄 문구.
pub fn format_failed_projects_notice(failed: &[(String, String)]) -> Option<String> {
    if failed.is_empty() {
        return None;
    }
    let names: Vec<&str> = failed.iter().map(|(n, _)| n.as_str()).collect();
    Some(format!(
        "일부 프로젝트의 컴파일 명령을 만들지 못했어요: {} (나머지 프로젝트로 정밀 탐색을 계속해요)",
        names.join(", ")
    ))
}

/// 편집기 위 한 줄 배너에 넣을 못 찾은 헤더 안내 문구 (`docs/stage6-contract.md` 4-7).
pub fn format_missing_includes_banner(includes: &[String]) -> String {
    const MAX_SHOWN: usize = 3;
    let shown = if includes.len() <= MAX_SHOWN {
        includes.join(", ")
    } else {
        format!(
            "{} 외 {}개",
            includes[..MAX_SHOWN].join(", "),
            includes.len() - MAX_SHOWN
        )
    };
    format!(
        "이 파일이 쓰는 헤더를 못 찾았어요: {shown} — 생성 단계(빌드)를 한 번 돌리면 정확해져요"
    )
}

/// 파일 경로를 OS 구분자·Windows 대소문자 차이에 무관한 키 문자열로 정규화한다.
pub fn normalize_clangd_path_key(path: &Path) -> String {
    let norm = normalize_rel_path(path);
    if cfg!(windows) {
        norm.to_ascii_lowercase()
    } else {
        norm
    }
}

/// 파일별 못 찾은 헤더(`MissingIncludes`)와 사용자가 닫은 `(파일, 헤더 묶음)` 기억 상태.
#[derive(Debug, Default)]
pub struct MissingIncludesState {
    active: HashMap<String, Vec<String>>,
    dismissed: HashMap<String, Vec<String>>,
}

impl MissingIncludesState {
    /// `ClangdEvent::MissingIncludes` 도착 시 갱신한다.
    /// 헤더 목록이 비어 있으면(다 찾게 됨) 띠와 닫기 기억을 모두 지운다.
    pub fn update(&mut self, path: &Path, includes: Vec<String>) {
        let key = normalize_clangd_path_key(path);
        if includes.is_empty() {
            self.active.remove(&key);
            self.dismissed.remove(&key);
        } else {
            self.active.insert(key, includes);
        }
    }

    /// 사용자가 특정 파일의 특정 헤더 묶음 배너에서 `[닫기]`를 누름.
    pub fn dismiss(&mut self, key: String, includes: Vec<String>) {
        self.dismissed.insert(key, includes);
    }

    /// clangd 재시작/멈춤 시 현재 표시 중인 목록만 비운다(같은 세션의 닫기 기억은 유지).
    pub fn clear_active(&mut self) {
        self.active.clear();
    }

    /// 프로젝트 전환 시 모든 상태를 초기화한다.
    pub fn clear_all(&mut self) {
        self.active.clear();
        self.dismissed.clear();
    }

    /// 현재 보고된 못 찾은 헤더가 하나라도 있는지 여부.
    pub fn has_any(&self) -> bool {
        !self.active.is_empty()
    }

    /// 닫힌 묶음을 제외한, 편집기에 실제로 보여 줄 `정규화 경로 키 -> 헤더 목록` 맵을 만든다.
    pub fn visible_map(&self) -> HashMap<String, Vec<String>> {
        self.active
            .iter()
            .filter(|(k, inc)| self.dismissed.get(*k) != Some(*inc))
            .map(|(k, inc)| (k.clone(), inc.clone()))
            .collect()
    }
}

/// 참조 결과 위쪽에서 서로 다른 파일 경로를 최대 `limit`개 뽑아 `Clangd::prefetch`에 넘긴다.
pub fn top_prefetch_paths_from_usages(usages: &Usages, limit: usize) -> Vec<PathBuf> {
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for item in &usages.items {
        if out.len() >= limit {
            break;
        }
        let key = normalize_clangd_path_key(&item.path);
        if seen.insert(key) {
            out.push(item.path.clone());
        }
    }
    out
}

/// 호출 관계 결과 위쪽에서 서로 다른 파일 경로를 최대 `limit`개 뽑아 `Clangd::prefetch`에 넘긴다.
pub fn top_prefetch_paths_from_calls(calls: &Calls, limit: usize) -> Vec<PathBuf> {
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for edge in &calls.edges {
        for site in &edge.sites {
            if out.len() >= limit {
                return out;
            }
            let key = normalize_clangd_path_key(&site.path);
            if seen.insert(key) {
                out.push(site.path.clone());
            }
        }
        if out.len() >= limit {
            break;
        }
        let key = normalize_clangd_path_key(&edge.other.path);
        if seen.insert(key) {
            out.push(edge.other.path.clone());
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use ide_core::clangd::{CallDir, CallEdge};
    use ide_core::compdb::CdbSource;
    use ide_core::symbols::{Symbol, SymbolKind, Usage, UsageKind};

    use super::*;

    fn sample_binary() -> ClangdBinary {
        ClangdBinary {
            path: PathBuf::from("/usr/bin/clangd"),
            version: "clangd version 20.1.0".into(),
        }
    }

    fn sample_cdb() -> CdbReport {
        CdbReport {
            source: CdbSource::MsBuild,
            dir: PathBuf::from("/tmp/cdb"),
            file_count: 42,
            failed_projects: Vec::new(),
            stale_index: Vec::new(),
        }
    }

    #[test]
    fn status_bar_view_covers_all_phases_and_tooltips() {
        assert!(status_bar_view(&ClangdPhase::NoProject, None, None, false).is_none());

        let starting = status_bar_view(&ClangdPhase::Starting, None, None, false).unwrap();
        assert_eq!(starting.label, "정밀 탐색 준비 중");
        assert!(!starting.clickable);

        let indexing = status_bar_view(
            &ClangdPhase::Indexing {
                done: 37,
                total: 100,
            },
            Some(&sample_binary()),
            Some(&sample_cdb()),
            false,
        )
        .unwrap();
        assert_eq!(indexing.label, "색인 중 37%");
        assert!(!indexing.clickable);
        assert!(indexing.tooltip.contains("Visual Studio"));
        assert!(indexing.tooltip.contains("42개 파일"));

        let indexing_zero = status_bar_view(
            &ClangdPhase::Indexing { done: 0, total: 0 },
            None,
            None,
            false,
        )
        .unwrap();
        assert_eq!(indexing_zero.label, "색인 중…");

        let ready = status_bar_view(
            &ClangdPhase::Ready,
            Some(&sample_binary()),
            Some(&sample_cdb()),
            false,
        )
        .unwrap();
        assert_eq!(ready.label, "정밀 탐색");
        assert!(!ready.clickable);
        assert!(ready.tooltip.contains("clangd version 20.1.0"));
        assert!(ready.tooltip.contains("Visual Studio"));
        assert!(ready.tooltip.contains("42개 파일"));

        let missing_win = status_bar_view(&ClangdPhase::MissingBinary, None, None, true).unwrap();
        assert_eq!(missing_win.label, "정밀 탐색 꺼짐: clangd 없음");
        assert!(missing_win.clickable);
        assert!(missing_win.show_download_button);

        let missing_mac = status_bar_view(&ClangdPhase::MissingBinary, None, None, false).unwrap();
        assert!(!missing_mac.show_download_button);

        let restarting = status_bar_view(&ClangdPhase::Restarting, None, None, false).unwrap();
        assert_eq!(restarting.label, "정밀 탐색 다시 시작 중");
        assert!(!restarting.clickable);

        let failed = status_bar_view(
            &ClangdPhase::Failed("비정상 종료".into()),
            None,
            None,
            false,
        )
        .unwrap();
        assert_eq!(failed.label, "정밀 탐색 꺼짐");
        assert!(failed.clickable);
        assert!(failed.tooltip.contains("비정상 종료"));
    }

    #[test]
    fn missing_includes_dismissal_hides_same_set_and_reshows_on_change_or_clear() {
        let mut st = MissingIncludesState::default();
        let file = Path::new("src/net/PacketHandler.cpp");
        let inc1 = vec!["Login.pb.h".to_string()];

        st.update(file, inc1.clone());
        assert_eq!(st.visible_map().len(), 1);

        let key = normalize_clangd_path_key(file);
        st.dismiss(key.clone(), inc1.clone());
        assert!(st.visible_map().is_empty());

        // 같은 묶음이 다시 와도 숨긴 상태 유지
        st.update(file, inc1);
        assert!(st.visible_map().is_empty());

        // 다른 헤더 묶음으로 바뀌면 다시 표시
        let inc2 = vec!["Login.pb.h".to_string(), "Chat.pb.h".to_string()];
        st.update(file, inc2);
        assert_eq!(st.visible_map().len(), 1);

        // 다 찾게 되면(빈 목록) 지워지고 닫기 기억도 초기화
        st.update(file, Vec::new());
        assert!(st.visible_map().is_empty());
        st.update(file, vec!["Login.pb.h".to_string()]);
        assert_eq!(st.visible_map().len(), 1);
    }

    #[test]
    fn formats_missing_includes_banner_and_prefetch_lists() {
        let one = format_missing_includes_banner(&["Login.pb.h".into()]);
        assert_eq!(
            one,
            "이 파일이 쓰는 헤더를 못 찾았어요: Login.pb.h — 생성 단계(빌드)를 한 번 돌리면 정확해져요"
        );
        let many = format_missing_includes_banner(&[
            "A.pb.h".into(),
            "B.pb.h".into(),
            "C.pb.h".into(),
            "D.pb.h".into(),
        ]);
        assert!(many.contains("A.pb.h, B.pb.h, C.pb.h 외 1개"));

        let sym = Symbol {
            name: "Update".into(),
            scope: Some("Player".into()),
            kind: SymbolKind::Method,
            path: PathBuf::from("src/Player.cpp"),
            line: 10,
            col: 0,
            end_line: 20,
            is_definition: true,
            from_macro: false,
        };
        let make_usage = |p: &str| Usage {
            path: PathBuf::from(p),
            line: 1,
            col: 0,
            len: 6,
            kind: UsageKind::Call,
            sure: true,
            line_text: String::new(),
            container: None,
        };
        let usages = Usages {
            target: sym.clone(),
            items: vec![
                make_usage("src/a.cpp"),
                make_usage("src/a.cpp"),
                make_usage("src/b.cpp"),
                make_usage("src/c.cpp"),
            ],
            hidden_other_class: 0,
        };
        assert_eq!(
            top_prefetch_paths_from_usages(&usages, 2),
            vec![PathBuf::from("src/a.cpp"), PathBuf::from("src/b.cpp")]
        );

        let calls = Calls {
            target: sym.clone(),
            dir: CallDir::Outgoing,
            edges: vec![CallEdge {
                other: sym,
                sites: vec![make_usage("src/caller.cpp")],
            }],
        };
        assert_eq!(
            top_prefetch_paths_from_calls(&calls, 4),
            vec![
                PathBuf::from("src/caller.cpp"),
                PathBuf::from("src/Player.cpp")
            ]
        );
    }
}
