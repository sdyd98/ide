//! 지시 기록: 줄에 단 지시, 위치 추적, 검토 지시 파일 (docs/stage3-contract.md 3-2).

use std::io;
use std::path::{Path, PathBuf};

use crate::project::Project;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NoteStatus {
    Draft,
    Sent,
    Changed,
    Resolved,
}

impl NoteStatus {
    pub fn label(self) -> &'static str {
        match self {
            NoteStatus::Draft => "작성 중",
            NoteStatus::Sent => "전송됨",
            NoteStatus::Changed => "바뀜 · 다시 볼 것",
            NoteStatus::Resolved => "확인 완료",
        }
    }
}

/// 지시를 만들 때의 코드. 위치를 다시 찾을 때 쓴다.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Anchor {
    /// 앞 3줄.
    pub before: Vec<String>,
    /// 지시한 줄들.
    pub lines: Vec<String>,
    /// 뒤 3줄.
    pub after: Vec<String>,
    /// 소속 함수/클래스. 예: "PacketHandler::OnLogin".
    pub symbol: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Note {
    pub id: u64,
    /// 프로젝트 기준 상대 경로.
    pub path: PathBuf,
    /// 1부터, 지금 위치.
    pub start_line: u32,
    /// 포함.
    pub end_line: u32,
    pub anchor: Anchor,
    pub text: String,
    pub status: NoteStatus,
    /// 유닉스 초.
    pub created_at: u64,
    pub sent_at: Option<u64>,
    /// 보낸 에이전트 (패인 ID).
    pub sent_to: Option<String>,
    pub review_file: Option<PathBuf>,
}

/// 보내기 준비 결과.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PreparedSend {
    /// 절대 경로.
    pub review_file: PathBuf,
    /// 에이전트에 보낼 한 줄.
    pub prompt: String,
    pub note_ids: Vec<u64>,
}

/// `.ide/notes.json`에 저장되는 지시 목록.
#[derive(Debug, Clone)]
pub struct NoteStore {
    notes: Vec<Note>,
}

impl NoteStore {
    pub fn load(project: &Project) -> io::Result<NoteStore> {
        let _ = project;
        todo!("3단계: Claude 구현 중 (stage3-engine)")
    }

    pub fn save(&self) -> io::Result<()> {
        todo!("3단계: Claude 구현 중 (stage3-engine)")
    }

    pub fn notes(&self) -> &[Note] {
        &self.notes
    }

    pub fn for_file(&self, path: &Path) -> Vec<&Note> {
        self.notes.iter().filter(|n| n.path == path).collect()
    }

    pub fn add(
        &mut self,
        path: &Path,
        start_line: u32,
        end_line: u32,
        file_text: &str,
        text: &str,
    ) -> u64 {
        let _ = (path, start_line, end_line, file_text, text);
        todo!("3단계: Claude 구현 중 (stage3-engine)")
    }

    pub fn set_text(&mut self, id: u64, text: &str) {
        let _ = (id, text);
        todo!("3단계: Claude 구현 중 (stage3-engine)")
    }

    pub fn set_status(&mut self, id: u64, status: NoteStatus) {
        let _ = (id, status);
        todo!("3단계: Claude 구현 중 (stage3-engine)")
    }

    pub fn remove(&mut self, id: u64) {
        let _ = id;
        todo!("3단계: Claude 구현 중 (stage3-engine)")
    }

    pub fn relocate(&mut self, path: &Path, file_text: &str) -> Vec<u64> {
        let _ = (path, file_text);
        todo!("3단계: Claude 구현 중 (stage3-engine)")
    }

    pub fn prepare_send(&mut self, ids: &[u64], pane_id: &str) -> io::Result<PreparedSend> {
        let _ = (ids, pane_id);
        todo!("3단계: Claude 구현 중 (stage3-engine)")
    }
}
