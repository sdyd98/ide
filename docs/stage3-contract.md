# 3단계 약속: 지휘 (에이전트 상태 + 줄 골라 지시 보내기)

- 작성: Claude (엔진 담당) / 합의: Antigravity (화면 담당) / 2026-12-01
- 3단계 목표 (plan 6장): **IDE에서 줄을 골라 LLM에게 지시하고 반영을 확인한다.**
- 코드 위치: `crates/herdr-client/src/lib.rs`(보내기·이동·상태 감시), `crates/ide-core/src/notes.rs`(지시 기록, 위치 추적, 검토 지시 파일). 바꿀 때는 이 문서를 먼저 고치고 상대에게 알린다.

---

## 1. 담당과 브랜치 (1·2단계와 같음)

| 영역 | 담당 | 브랜치 / 작업 폴더 |
| :-- | :-- | :-- |
| `ide-app` 화면 | Antigravity | `stage3-ui` / `~/ai-project/ide` |
| `herdr-client`, `ide-core` 엔진 | Claude | `stage3-engine` / `~/ai-project/ide/.worktrees/engine` |

## 2. 설계 결정

- **지시는 항상 파일로 보낸다.** 지시 하나든 여럿이든 `.ide/reviews/<시각>.md`에 쓰고, 에이전트에는 한 줄만 보낸다 ("이 파일의 지시 N건을 읽고 고쳐 주세요"). 코드 인용에 줄바꿈이 섞여도 터미널 입력창에서 깨지지 않고, 지시 이력이 파일로 남는다. (plan 3-3)
- **상태 4단계:** 작성 중 → 전송됨 → 바뀜(다시 볼 것) → 확인 완료. "LLM이 그 줄을 건드렸다"는 자동으로 "바뀜"이 되고, "제대로 고쳤다"는 사용자가 직접 "확인 완료"로 바꾼다.
- **위치 추적:** 지시마다 줄 번호 + 앞뒤 3줄 + 지시한 줄들 + 소속 함수/클래스 이름(tree-sitter)을 저장한다. LLM이 위쪽에 코드를 넣어 줄이 밀려도 다시 찾는다.
- **에이전트 상태는 herdr 이벤트로 받는다.** 상태가 바뀌면 `agent.list`를 다시 읽어 목록 전체를 넘긴다 (herdr의 상태 값이 가끔 늦거나 틀려서, 이벤트는 "다시 읽을 때"라는 신호로만 쓴다). 이벤트가 끊겨도 10초마다 한 번 다시 읽는다.
- **보낼 때:** 대상 에이전트가 `idle`/`done`이면 바로 보내고, `working`/`blocked`면 IDE 대기열에 두었다가 `idle`/`done`이 되면 보낸다.
- 지시 기록은 `.ide/notes.json`에 저장한다 (IDE를 다시 켜도 남는다).

## 3. 엔진이 주는 것

모든 함수는 블로킹이다. 화면은 백그라운드에서 부른다.

### 3-1. `herdr-client`

```rust
impl Client {
    /// 에이전트에 한 줄 지시를 보낸다 (herdr `agent.prompt`). `blocked`면 herdr가 거절한다 (Err).
    pub fn prompt(&self, pane_id: &str, text: &str) -> Result<()>;
    /// herdr 화면에서 그 에이전트 패인으로 이동 (`agent.focus`).
    pub fn focus(&self, pane_id: &str) -> Result<()>;
}

/// 에이전트 상태 감시. 바뀔 때마다 전체 목록을 넘긴다. drop하면 멈춘다.
pub struct AgentWatcher { .. }
impl AgentWatcher {
    /// `on_change`는 감시 스레드에서 불린다. 연결이 끊기면 다시 찾아 붙는다. 목록이 같으면 다시 부르지 않는다.
    pub fn start(on_change: impl Fn(Result<Vec<AgentInfo>, String>) + Send + Sync + 'static) -> AgentWatcher;
    /// (엔진 구현 때 추가) 연결 대상을 고정해서 시작 (테스트용).
    pub fn start_at(endpoint: Endpoint, on_change: ...) -> AgentWatcher;
}

impl AgentStatus { pub fn is_ready(self) -> bool }   // idle 또는 done: 지금 보내도 됨
```

### 3-2. `ide-core::notes`

```rust
pub enum NoteStatus { Draft, Sent, Changed, Resolved }
impl NoteStatus { pub fn label(self) -> &'static str }   // "작성 중", "전송됨", "바뀜 · 다시 볼 것", "확인 완료"

pub struct Anchor {
    pub before: Vec<String>,      // 앞 3줄
    pub lines: Vec<String>,       // 지시한 줄들
    pub after: Vec<String>,       // 뒤 3줄
    pub symbol: Option<String>,   // 예: "PacketHandler::OnLogin"
}

pub struct Note {
    pub id: u64,
    pub path: PathBuf,            // 프로젝트 기준 상대 경로
    pub start_line: u32,          // 1부터, 지금 위치 (위치 추적으로 바뀐다)
    pub end_line: u32,            // 포함
    pub anchor: Anchor,           // 지시를 만들 때의 코드
    pub text: String,             // 지시 내용
    pub status: NoteStatus,
    pub created_at: u64,          // 유닉스 초
    pub sent_at: Option<u64>,
    pub sent_to: Option<String>,  // 보낸 에이전트 (패인 ID)
    pub review_file: Option<PathBuf>,
}

/// `.ide/notes.json`에 저장되는 지시 목록.
pub struct NoteStore { .. }        // Clone 가능 (값 복사)
impl NoteStore {
    pub fn load(project: &Project) -> io::Result<NoteStore>;      // 파일이 없으면 빈 목록
    pub fn save(&self) -> io::Result<()>;                          // 임시 파일에 쓰고 바꿔치기
    pub fn notes(&self) -> &[Note];
    pub fn for_file(&self, path: &Path) -> Vec<&Note>;
    /// 새 지시 (작성 중). `file_text`는 지금 파일 내용(LF). 위치 추적용 앞뒤 줄과 소속 함수를 여기서 뽑는다.
    pub fn add(&mut self, path: &Path, start_line: u32, end_line: u32, file_text: &str, text: &str) -> u64;
    pub fn set_text(&mut self, id: u64, text: &str);
    pub fn set_status(&mut self, id: u64, status: NoteStatus);
    pub fn remove(&mut self, id: u64);
    /// 파일이 바뀌었을 때 그 파일의 지시들 위치를 다시 찾고, 보낸 지시의 줄이 바뀌었으면 "바뀜"으로 바꾼다.
    /// 바뀐 지시 ID들을 돌려준다.
    pub fn relocate(&mut self, path: &Path, file_text: &str) -> Vec<u64>;
    /// 지시들을 검토 지시 파일로 쓰고, 상태를 "전송됨"으로 바꾼다. 에이전트에 보낼 한 줄을 돌려준다.
    /// (실제 보내기는 화면이 `Client::prompt`로 한다. 실패하면 `set_status(Draft)`로 되돌린다.)
    pub fn prepare_send(&mut self, ids: &[u64], pane_id: &str) -> io::Result<PreparedSend>;
}

// (엔진 구현 때 추가) 화면에서 직접 쓸 수 있는 것
impl NoteStore { pub fn get(&self, id: u64) -> Option<&Note>; }
pub fn make_anchor(file_text: &str, start_line: u32, end_line: u32) -> Anchor;
pub fn enclosing_symbol(file_text: &str, line: u32) -> Option<String>;   // 예: "PacketHandler::OnLogin"
pub enum Located { Same { start, end }, Changed { start, end }, Lost }
pub fn locate(anchor: &Anchor, file_text: &str, hint_line: u32) -> Located;

pub struct PreparedSend {
    pub review_file: PathBuf,     // 절대 경로
    pub prompt: String,           // 에이전트에 보낼 한 줄
    pub note_ids: Vec<u64>,
}
```

## 4. 화면이 할 것 (`ide-app`, 3단계)

1. **비교 탭의 줄 메모:** `on_add_annotation`(+ 버튼, 여러 줄 선택) → 줄 아래에 입력칸 → 저장하면 `NoteStore::add`. 이미 있는 지시는 줄 아래 메모로 보이고 상태 표시(작성 중/전송됨/바뀜/확인 완료), 고치기·지우기.
2. **편집 탭:** 지시가 있는 줄은 줄 강조 + 거터 아이콘. 선택 영역에서 단축키나 오른쪽 클릭 메뉴로 "지시 추가" → 떠 있는 입력칸.
3. **지시 기록 도구 창** (오른쪽 막대): 상태별 목록, 체크해서 고르기, 보낼 에이전트 고르기 (기본값: 작업 폴더가 프로젝트 폴더인 에이전트), "보내기" 버튼, 대기 중 표시, "확인 완료" / 지우기. 항목을 누르면 그 줄로 이동.
4. **보내기:** `prepare_send` → 에이전트가 준비됐으면 `Client::prompt`, 아니면 대기열 → `AgentWatcher`에서 준비되면 보냄. 실패하면 상태를 "작성 중"으로 되돌리고 알림.
5. **파일이 바뀌면** (`FileEvent`, 2단계 갱신과 함께): 그 파일의 지시를 `relocate` → 바뀐 지시는 목록·메모에 "바뀜 · 다시 볼 것" 표시.
6. **에이전트 창:** 폴링 대신 `AgentWatcher`. `blocked`(확인 필요)는 가장 눈에 띄게, 누르면 `Client::focus`로 그 패인으로 이동.
7. 2단계 작은 점: 검토 완료 직후 비교 탭 상태바에 남는 "수정" 글자 지우기. 검토 완료에 확인 단계(또는 되돌리기) 넣기.
