//! 화면과 무관한 IDE 엔진. GPUI에 절대 의존하지 않는다.
//!
//! 1단계 약속은 `docs/stage1-contract.md`. 모든 함수는 블로킹이므로 화면은 백그라운드에서 부른다.
//!
//! - [`text`]: 파일 읽기·저장 (인코딩 감지, 줄바꿈 보존)
//! - [`project`]: 프로젝트 폴더, 무시 규칙, 파일 트리, 빠른 파일 열기
//! - [`watch`]: 파일 감시
//!
//! - [`review`]: 검토 기준점과 바뀐 파일 목록 (2단계, `docs/stage2-contract.md`)
//! - [`buildfiles`]: 빌드 파일 짝 검사 (2단계)
//!
//! - [`notes`]: 지시 기록, 위치 추적, 검토 지시 파일 (3단계, `docs/stage3-contract.md`)
//!
//! - [`symbols`]: 심볼 색인, 정의로 이동, 참조 찾기, 헤더↔소스 (4단계, `docs/stage4-contract.md`)
//!
//! - [`solution`]: 솔루션·프로젝트·필터 읽기, git 브랜치 (Rider 화면 맞추기, `docs/rider-ui-contract.md`)
//!
//! - [`build`]: Visual Studio 찾기, MSBuild 실행·취소, 빌드 출력에서 오류 읽기 (5단계, `docs/stage5-contract.md`)
//!
//! - [`solution::plan_open`], [`recent`]: 솔루션으로 열기, 최근 목록 (`docs/sln-open-contract.md`)
//!
//! - [`compdb`], [`clangd`]: 컴파일 명령 만들기, clangd 연결 (6단계, `docs/stage6-contract.md`)

pub mod build;
pub mod buildfiles;
pub mod clangd;
pub mod compdb;
pub mod notes;
pub mod project;
pub mod recent;
pub mod review;
pub mod solution;
pub mod symbols;
pub mod text;
pub mod watch;
