//! 지시 기록: 줄에 단 지시, 위치 추적, 검토 지시 파일 (docs/stage3-contract.md 3-2).
//!
//! - 저장: `.ide/notes.json`
//! - 위치 추적: 지시를 만들 때 지시한 줄들 + 앞뒤 3줄 + 소속 함수/클래스를 저장해 두고, 파일이 바뀌면 다시 찾는다.
//!   지시한 줄이 그대로 있으면 (줄 번호만 밀렸어도) "그대로", 앞뒤 줄은 찾았는데 가운데가 다르면 "바뀜".
//! - 보내기: 지시들을 `.ide/reviews/<시각>.md`에 쓰고, 에이전트에는 그 파일을 읽으라는 한 줄만 보낸다.

use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

use crate::project::Project;

/// 앞뒤로 몇 줄을 함께 저장할지.
const CONTEXT_LINES: usize = 3;
/// 같은 줄들이 여러 곳에 있을 때 원래 위치에서 이만큼 안쪽이면 같은 곳으로 본다.
const NOTES_FILE: &str = "notes.json";
const REVIEWS_DIR: &str = "reviews";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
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
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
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

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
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

#[derive(Debug, Default, Serialize, Deserialize)]
struct NotesFile {
    version: u32,
    next_id: u64,
    notes: Vec<Note>,
}

/// `.ide/notes.json`에 저장되는 지시 목록.
#[derive(Debug, Clone)]
pub struct NoteStore {
    root: PathBuf,
    next_id: u64,
    notes: Vec<Note>,
}

fn now_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

/// 유닉스 초 → (년, 월, 일, 시, 분, 초) UTC. (Howard Hinnant의 civil_from_days)
fn utc_parts(secs: u64) -> (i64, u32, u32, u32, u32, u32) {
    let days = (secs / 86_400) as i64;
    let rem = secs % 86_400;
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    let y = yoe + era * 400 + i64::from(m <= 2);
    (
        y,
        m,
        d,
        (rem / 3_600) as u32,
        (rem % 3_600 / 60) as u32,
        (rem % 60) as u32,
    )
}

fn text_lines(text: &str) -> Vec<&str> {
    // 끝의 빈 줄 하나(마지막 줄바꿈 뒤)는 줄로 세지 않는다.
    let mut lines: Vec<&str> = text.split('\n').collect();
    if lines.last() == Some(&"") {
        lines.pop();
    }
    lines
}

/// 줄 비교: 끝 공백 차이는 무시한다.
fn same_line(a: &str, b: &str) -> bool {
    a.trim_end() == b.trim_end()
}

fn block_at(lines: &[&str], start: usize, block: &[String]) -> bool {
    start + block.len() <= lines.len()
        && block
            .iter()
            .zip(&lines[start..start + block.len()])
            .all(|(b, l)| same_line(b, l))
}

/// `block`이 나오는 위치들 (0부터).
fn find_block(lines: &[&str], block: &[String]) -> Vec<usize> {
    if block.is_empty() || block.len() > lines.len() {
        return Vec::new();
    }
    (0..=lines.len() - block.len())
        .filter(|&i| block_at(lines, i, block))
        .collect()
}

fn closest(candidates: &[usize], hint: usize) -> Option<usize> {
    candidates.iter().copied().min_by_key(|&c| c.abs_diff(hint))
}

/// 다시 찾은 결과 (줄 번호는 1부터, 포함).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Located {
    /// 지시한 줄들이 그대로 있다 (줄 번호가 밀렸을 수 있음).
    Same { start: u32, end: u32 },
    /// 앞뒤 줄로 자리는 찾았지만 지시한 줄들이 바뀌었다.
    Changed { start: u32, end: u32 },
    /// 찾지 못했다 (지워졌거나 크게 바뀜).
    Lost,
}

/// 기준 코드를 지금 파일에서 다시 찾는다. `hint_line`은 마지막으로 알던 시작 줄(1부터).
pub fn locate(anchor: &Anchor, file_text: &str, hint_line: u32) -> Located {
    let lines = text_lines(file_text);
    let hint = hint_line.saturating_sub(1) as usize;
    let n = anchor.lines.len().max(1);

    // 1) 지시한 줄들이 그대로 있는 곳. 여러 곳이면 앞 줄도 맞는 곳, 그다음 원래 위치에 가까운 곳.
    let exact = find_block(&lines, &anchor.lines);
    if !exact.is_empty() {
        let with_context: Vec<usize> = exact
            .iter()
            .copied()
            .filter(|&s| {
                anchor.before.is_empty()
                    || (s >= anchor.before.len()
                        && block_at(&lines, s - anchor.before.len(), &anchor.before))
            })
            .collect();
        let pool = if with_context.is_empty() {
            &exact
        } else {
            &with_context
        };
        if let Some(s) = closest(pool, hint) {
            return Located::Same {
                start: s as u32 + 1,
                end: (s + n) as u32,
            };
        }
    }

    // 2) 앞뒤 줄로 자리를 찾는다: 앞 블록 뒤 ~ 뒤 블록 앞이 바뀐 지시 자리.
    let before_hits = find_block(&lines, &anchor.before);
    let after_hits = find_block(&lines, &anchor.after);
    let mut best: Option<(usize, usize)> = None; // (start, end_exclusive)
    for &b in &before_hits {
        let from = b + anchor.before.len();
        // 지시한 줄 수보다 너무 멀리 떨어진 뒤 블록은 같은 자리로 보지 않는다.
        if let Some(&a) = after_hits
            .iter()
            .filter(|&&a| a >= from && a - from <= n + 50)
            .min()
        {
            let candidate = (from, a);
            let better = best.is_none_or(|(s, _)| s.abs_diff(hint) > from.abs_diff(hint));
            if better {
                best = Some(candidate);
            }
        }
    }
    if let Some((s, e)) = best {
        let end = e.max(s + 1);
        return Located::Changed {
            start: s as u32 + 1,
            end: end as u32,
        };
    }
    // 앞이나 뒤 한쪽만 찾았으면 그 옆 같은 줄 수만큼을 자리로 본다.
    if let Some(b) = closest(&before_hits, hint.saturating_sub(anchor.before.len())) {
        let s = b + anchor.before.len();
        if s < lines.len() {
            let e = (s + n).min(lines.len());
            return Located::Changed {
                start: s as u32 + 1,
                end: e as u32,
            };
        }
    }
    if let Some(a) = closest(&after_hits, hint + n)
        && a > 0
    {
        let s = a.saturating_sub(n);
        return Located::Changed {
            start: s as u32 + 1,
            end: a as u32,
        };
    }
    Located::Lost
}

/// `line`(1부터)을 감싸는 함수/클래스 이름. 예: "PacketHandler::OnLogin", "Session".
pub fn enclosing_symbol(file_text: &str, line: u32) -> Option<String> {
    let mut parser = tree_sitter::Parser::new();
    parser
        .set_language(&tree_sitter_cpp::LANGUAGE.into())
        .ok()?;
    let tree = parser.parse(file_text, None)?;
    let row = line.saturating_sub(1) as usize;
    let text_line = file_text.split('\n').nth(row).unwrap_or("");
    let column = text_line.len() - text_line.trim_start().len();
    let point = tree_sitter::Point { row, column };
    let mut node = tree.root_node().descendant_for_point_range(point, point)?;

    let node_text =
        |n: tree_sitter::Node| n.utf8_text(file_text.as_bytes()).ok().map(str::to_owned);
    let mut function: Option<String> = None;
    let mut class: Option<String> = None;
    loop {
        match node.kind() {
            "function_definition" if function.is_none() => {
                // 선언부 안쪽의 이름 (qualified_identifier, identifier, field_identifier, destructor_name …)
                let mut decl = node.child_by_field_name("declarator");
                while let Some(d) = decl {
                    match d.kind() {
                        "function_declarator" | "pointer_declarator" | "reference_declarator" => {
                            decl = d.child_by_field_name("declarator");
                        }
                        _ => break,
                    }
                }
                function = decl.and_then(node_text);
            }
            "class_specifier" | "struct_specifier" if class.is_none() => {
                class = node.child_by_field_name("name").and_then(node_text);
            }
            _ => {}
        }
        match node.parent() {
            Some(p) => node = p,
            None => break,
        }
    }
    match (function, class) {
        (Some(f), Some(c)) if !f.contains("::") => Some(format!("{c}::{f}")),
        (Some(f), _) => Some(f),
        (None, Some(c)) => Some(c),
        (None, None) => None,
    }
}

/// 지시를 만들 때의 기준 코드를 뽑는다.
pub fn make_anchor(file_text: &str, start_line: u32, end_line: u32) -> Anchor {
    let lines = text_lines(file_text);
    let start = (start_line.max(1) - 1) as usize;
    let end = (end_line.max(start_line) as usize).min(lines.len());
    let start = start.min(end);
    let owned = |s: &[&str]| s.iter().map(|l| l.to_string()).collect::<Vec<_>>();
    Anchor {
        before: owned(&lines[start.saturating_sub(CONTEXT_LINES)..start]),
        lines: owned(&lines[start..end]),
        after: owned(&lines[end..(end + CONTEXT_LINES).min(lines.len())]),
        symbol: enclosing_symbol(file_text, start_line),
    }
}

fn code_fence_lang(path: &Path) -> &'static str {
    match path
        .extension()
        .and_then(|e| e.to_str())
        .map(str::to_ascii_lowercase)
        .as_deref()
    {
        Some("cpp" | "cc" | "cxx" | "c" | "h" | "hpp" | "hxx" | "inl" | "ipp") => "cpp",
        Some("cmake") | Some("txt") => "",
        _ => "",
    }
}

impl NoteStore {
    fn ide_dir(&self) -> PathBuf {
        self.root.join(".ide")
    }

    /// `.ide/notes.json`을 읽는다. 없으면 빈 목록.
    pub fn load(project: &Project) -> io::Result<NoteStore> {
        let root = project.root().to_path_buf();
        let path = root.join(".ide").join(NOTES_FILE);
        let file: NotesFile = match std::fs::read(&path) {
            Ok(bytes) => serde_json::from_slice(&bytes).map_err(|e| {
                io::Error::new(io::ErrorKind::InvalidData, format!("notes.json: {e}"))
            })?,
            Err(e) if e.kind() == io::ErrorKind::NotFound => NotesFile::default(),
            Err(e) => return Err(e),
        };
        let next_id = file
            .next_id
            .max(file.notes.iter().map(|n| n.id + 1).max().unwrap_or(1));
        Ok(NoteStore {
            root,
            next_id: next_id.max(1),
            notes: file.notes,
        })
    }

    /// 임시 파일에 쓰고 바꿔치기한다.
    pub fn save(&self) -> io::Result<()> {
        let dir = self.ide_dir();
        std::fs::create_dir_all(&dir)?;
        let file = NotesFile {
            version: 1,
            next_id: self.next_id,
            notes: self.notes.clone(),
        };
        let json = serde_json::to_vec_pretty(&file).map_err(io::Error::other)?;
        let mut temp = tempfile::NamedTempFile::new_in(&dir)?;
        temp.write_all(&json)?;
        temp.as_file().sync_all()?;
        temp.persist(dir.join(NOTES_FILE)).map_err(|e| e.error)?;
        Ok(())
    }

    pub fn notes(&self) -> &[Note] {
        &self.notes
    }

    pub fn get(&self, id: u64) -> Option<&Note> {
        self.notes.iter().find(|n| n.id == id)
    }

    pub fn for_file(&self, path: &Path) -> Vec<&Note> {
        self.notes.iter().filter(|n| n.path == path).collect()
    }

    /// 새 지시 (작성 중). `file_text`는 지금 파일 내용(LF).
    pub fn add(
        &mut self,
        path: &Path,
        start_line: u32,
        end_line: u32,
        file_text: &str,
        text: &str,
    ) -> u64 {
        let id = self.next_id;
        self.next_id += 1;
        let (start_line, end_line) = (start_line.max(1), end_line.max(start_line.max(1)));
        self.notes.push(Note {
            id,
            path: path.to_path_buf(),
            start_line,
            end_line,
            anchor: make_anchor(file_text, start_line, end_line),
            text: text.to_string(),
            status: NoteStatus::Draft,
            created_at: now_secs(),
            sent_at: None,
            sent_to: None,
            review_file: None,
        });
        id
    }

    fn get_mut(&mut self, id: u64) -> Option<&mut Note> {
        self.notes.iter_mut().find(|n| n.id == id)
    }

    pub fn set_text(&mut self, id: u64, text: &str) {
        if let Some(n) = self.get_mut(id) {
            n.text = text.to_string();
        }
    }

    pub fn set_status(&mut self, id: u64, status: NoteStatus) {
        if let Some(n) = self.get_mut(id) {
            n.status = status;
        }
    }

    pub fn remove(&mut self, id: u64) {
        self.notes.retain(|n| n.id != id);
    }

    /// 그 파일의 지시들 위치를 다시 찾는다. 보낸 지시의 줄이 바뀌었으면 "바뀜"으로 바꾼다.
    /// 위치나 상태가 바뀐 지시 ID들을 돌려준다.
    pub fn relocate(&mut self, path: &Path, file_text: &str) -> Vec<u64> {
        let mut touched = Vec::new();
        for note in self.notes.iter_mut().filter(|n| n.path == path) {
            let before = (note.start_line, note.end_line, note.status);
            match locate(&note.anchor, file_text, note.start_line) {
                Located::Same { start, end } => {
                    note.start_line = start;
                    note.end_line = end;
                }
                Located::Changed { start, end } => {
                    note.start_line = start;
                    note.end_line = end;
                    if note.status == NoteStatus::Sent {
                        note.status = NoteStatus::Changed;
                    }
                }
                Located::Lost => {
                    if note.status == NoteStatus::Sent {
                        note.status = NoteStatus::Changed;
                    }
                }
            }
            if before != (note.start_line, note.end_line, note.status) {
                touched.push(note.id);
            }
        }
        touched
    }

    /// 지시들을 검토 지시 파일로 쓰고 상태를 "전송됨"으로 바꾼다. 에이전트에 보낼 한 줄을 돌려준다.
    /// 지금 파일 내용으로 위치를 한 번 더 맞춘 뒤 그 코드를 인용한다.
    pub fn prepare_send(&mut self, ids: &[u64], pane_id: &str) -> io::Result<PreparedSend> {
        let picked: Vec<u64> = ids
            .iter()
            .copied()
            .filter(|id| self.get(*id).is_some())
            .collect();
        if picked.is_empty() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "보낼 지시가 없음",
            ));
        }
        let now = now_secs();
        let (y, mo, d, h, mi, s) = utc_parts(now);
        let stamp = format!("{y:04}{mo:02}{d:02}-{h:02}{mi:02}{s:02}");
        let reviews = self.ide_dir().join(REVIEWS_DIR);
        std::fs::create_dir_all(&reviews)?;
        // 같은 초에 두 번 보내도 덮어쓰지 않게.
        let mut file = reviews.join(format!("{stamp}.md"));
        let mut k = 2;
        while file.exists() {
            file = reviews.join(format!("{stamp}-{k}.md"));
            k += 1;
        }

        let mut md = format!(
            "# IDE 검토 지시 ({}건)\n\n- 만든 시각: {y:04}-{mo:02}-{d:02} {h:02}:{mi:02}:{s:02} UTC\n- 프로젝트: {}\n\n\
             각 항목의 \"지시\"대로 코드를 고쳐 주세요. 줄 번호는 이 파일을 만든 때 기준입니다.\n\
             이 파일은 고치지 말고, 다 반영하면 무엇을 바꿨는지 짧게 알려 주세요.\n",
            picked.len(),
            self.root.display()
        );
        for (i, id) in picked.iter().enumerate() {
            // 지금 파일로 위치를 맞추고 그 코드를 인용한다.
            let path = self.get(*id).map(|n| n.path.clone()).unwrap_or_default();
            if let Ok(decoded) = crate::text::load(&self.root.join(&path)) {
                self.relocate(&path, &decoded.text);
                let note = self.get(*id).cloned().expect("위에서 확인함");
                let lines = text_lines(&decoded.text);
                let s0 = (note.start_line.max(1) - 1) as usize;
                let e0 = (note.end_line as usize).min(lines.len()).max(s0);
                let code = lines[s0.min(lines.len())..e0].join("\n");
                let where_ = if note.start_line == note.end_line {
                    format!("{}줄", note.start_line)
                } else {
                    format!("{}~{}줄", note.start_line, note.end_line)
                };
                let symbol = note
                    .anchor
                    .symbol
                    .as_ref()
                    .map(|s| format!(" · `{s}`"))
                    .unwrap_or_default();
                md.push_str(&format!(
                    "\n## {}. `{}` {where_}{symbol}\n\n지금 코드:\n\n```{}\n{code}\n```\n\n지시: {}\n",
                    i + 1,
                    path.to_string_lossy().replace('\\', "/"),
                    code_fence_lang(&path),
                    note.text.trim()
                ));
            } else {
                let note = self.get(*id).cloned().expect("위에서 확인함");
                md.push_str(&format!(
                    "\n## {}. `{}` (파일을 찾지 못함)\n\n지시: {}\n",
                    i + 1,
                    path.to_string_lossy().replace('\\', "/"),
                    note.text.trim()
                ));
            }
        }
        std::fs::write(&file, md)?;

        for id in &picked {
            if let Some(n) = self.get_mut(*id) {
                n.status = NoteStatus::Sent;
                n.sent_at = Some(now);
                n.sent_to = Some(pane_id.to_string());
                n.review_file = Some(file.clone());
                // 보낸 때의 코드를 새 기준으로 삼는다 (그 뒤로 바뀌면 "바뀜").
            }
        }
        for id in &picked {
            let path = self.get(*id).map(|n| n.path.clone()).unwrap_or_default();
            if let Ok(decoded) = crate::text::load(&self.root.join(&path))
                && let Some(n) = self.get_mut(*id)
            {
                n.anchor = make_anchor(&decoded.text, n.start_line, n.end_line);
            }
        }

        let prompt = format!(
            "[IDE 검토 지시] {} 파일에 있는 지시 {}건을 읽고 코드를 고쳐 주세요. 그 파일은 고치지 말고, 끝나면 무엇을 바꿨는지 짧게 알려 주세요.",
            file.display(),
            picked.len()
        );
        Ok(PreparedSend {
            review_file: file,
            prompt,
            note_ids: picked,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // 들여쓰기를 지키려고 원시 문자열로 적는다 (줄 끝 `\`로 이으면 다음 줄 앞 공백이 지워진다).
    const CODE: &str = r#"#include "net/PacketHandler.h"

class Session;

void PacketHandler::OnLogin(const CS_Login& packet) {
    SC_LoginResult result{};
    result.result = packet.account[0] != '\0' ? 0 : 1;
    Send(SC_LoginResult::kId, &result, sizeof(result));
}

class Player {
public:
    void Update(float dt) {
        hp_ += 1;
    }
    int hp_ = 0;
};
"#;

    fn project() -> (tempfile::TempDir, Project) {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("src/net")).unwrap();
        std::fs::write(dir.path().join("src/net/PacketHandler.cpp"), CODE).unwrap();
        let p = Project::open(dir.path()).unwrap();
        (dir, p)
    }

    #[test]
    fn symbol_names() {
        assert_eq!(
            enclosing_symbol(CODE, 7).as_deref(),
            Some("PacketHandler::OnLogin")
        );
        assert_eq!(
            enclosing_symbol(CODE, 14).as_deref(),
            Some("Player::Update")
        );
        assert_eq!(enclosing_symbol(CODE, 16).as_deref(), Some("Player"));
        assert_eq!(enclosing_symbol(CODE, 1), None);
    }

    #[test]
    fn anchor_has_context_and_symbol() {
        let a = make_anchor(CODE, 7, 8);
        assert_eq!(a.lines.len(), 2);
        assert_eq!(a.before.len(), 3);
        assert_eq!(a.after.len(), 3);
        assert!(a.lines[0].contains("result.result"));
        assert_eq!(a.symbol.as_deref(), Some("PacketHandler::OnLogin"));
    }

    #[test]
    fn locate_follows_shifted_lines() {
        let a = make_anchor(CODE, 7, 8);
        // 위에 두 줄이 들어와 줄이 밀렸다.
        let shifted = format!("// 새 줄 1\n// 새 줄 2\n{CODE}");
        assert_eq!(locate(&a, &shifted, 7), Located::Same { start: 9, end: 10 });
        assert_eq!(locate(&a, CODE, 7), Located::Same { start: 7, end: 8 });
    }

    #[test]
    fn locate_detects_changed_lines() {
        let a = make_anchor(CODE, 7, 7);
        let edited = CODE.replace(
            "    result.result = packet.account[0] != '\\0' ? 0 : 1;\n",
            "    const bool ok = CheckAccount(packet);\n    result.result = ok ? 0 : 1;\n",
        );
        assert_eq!(
            locate(&a, &edited, 7),
            Located::Changed { start: 7, end: 8 }
        );
    }

    #[test]
    fn locate_lost_when_everything_is_gone() {
        let a = make_anchor(CODE, 7, 8);
        assert_eq!(locate(&a, "int main() {}\n", 7), Located::Lost);
    }

    #[test]
    fn store_round_trip_and_status_flow() {
        let (_dir, project) = project();
        let rel = Path::new("src/net/PacketHandler.cpp");
        let mut store = NoteStore::load(&project).unwrap();
        assert!(store.notes().is_empty());
        let id = store.add(rel, 7, 7, CODE, "계정 확인을 DB 조회로 바꿔 줘");
        assert_eq!(store.get(id).unwrap().status, NoteStatus::Draft);
        store.save().unwrap();

        let mut store = NoteStore::load(&project).unwrap();
        assert_eq!(store.notes().len(), 1);
        // 새로 추가해도 ID가 겹치지 않는다.
        let id2 = store.add(rel, 8, 8, CODE, "보내는 크기 확인");
        assert_ne!(id, id2);
        store.remove(id2);

        // 보내기: 지시 파일과 한 줄 문장.
        let sent = store.prepare_send(&[id], "w1:p1").unwrap();
        assert!(
            sent.review_file
                .starts_with(project.root().join(".ide/reviews"))
        );
        let md = std::fs::read_to_string(&sent.review_file).unwrap();
        assert!(md.contains("# IDE 검토 지시 (1건)"));
        assert!(md.contains("`src/net/PacketHandler.cpp` 7줄 · `PacketHandler::OnLogin`"));
        assert!(
            md.contains("```cpp\n    result.result = packet.account[0] != '\\0' ? 0 : 1;\n```")
        );
        assert!(md.contains("지시: 계정 확인을 DB 조회로 바꿔 줘"));
        assert!(!sent.prompt.contains('\n'));
        assert!(
            sent.prompt
                .contains(&sent.review_file.display().to_string())
        );
        let n = store.get(id).unwrap();
        assert_eq!(n.status, NoteStatus::Sent);
        assert_eq!(n.sent_to.as_deref(), Some("w1:p1"));

        // LLM이 위에 줄을 넣기만 하면 그대로 "전송됨", 그 줄을 고치면 "바뀜".
        let shifted = format!("// 추가\n{CODE}");
        store.relocate(rel, &shifted);
        assert_eq!(store.get(id).unwrap().status, NoteStatus::Sent);
        assert_eq!(store.get(id).unwrap().start_line, 8);
        let edited = shifted.replace("!= '\\0' ? 0 : 1", "!= '\\0' && CheckDb(packet) ? 0 : 1");
        let touched = store.relocate(rel, &edited);
        assert_eq!(touched, [id]);
        assert_eq!(store.get(id).unwrap().status, NoteStatus::Changed);

        // 사용자가 확인 완료.
        store.set_status(id, NoteStatus::Resolved);
        store.save().unwrap();
        assert_eq!(
            NoteStore::load(&project).unwrap().get(id).unwrap().status,
            NoteStatus::Resolved
        );
    }

    #[test]
    fn cp949_file_is_quoted_in_korean() {
        let dir = tempfile::tempdir().unwrap();
        let (bytes, _, _) = encoding_rs::EUC_KR.encode("int a; // 오래된 코드\r\nint b;\r\n");
        std::fs::write(dir.path().join("Old.cpp"), &bytes).unwrap();
        let project = Project::open(dir.path()).unwrap();
        let text = crate::text::load(&dir.path().join("Old.cpp")).unwrap().text;
        let mut store = NoteStore::load(&project).unwrap();
        let id = store.add(Path::new("Old.cpp"), 1, 1, &text, "주석을 영어로");
        let sent = store.prepare_send(&[id], "w1:p1").unwrap();
        let md = std::fs::read_to_string(sent.review_file).unwrap();
        assert!(md.contains("int a; // 오래된 코드"));
    }

    #[test]
    fn utc_date_conversion() {
        // 2026-12-01 00:00:00 UTC
        assert_eq!(utc_parts(1_796_083_200), (2026, 12, 1, 0, 0, 0));
        assert_eq!(utc_parts(0), (1970, 1, 1, 0, 0, 0));
        assert_eq!(utc_parts(951_782_400), (2000, 2, 29, 0, 0, 0));
    }
}
