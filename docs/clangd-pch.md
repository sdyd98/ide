# clangd PCH 색인 (고친 clangd)

## 왜
- clangd는 컴파일 명령에 있는 외부 PCH(`-include-pch`, Visual Studio `/Yu`)를 일부러 끈다. 그래서 배경 색인이 파일마다 pch.h(windows.h, STL 등)를 처음부터 다시 읽어 첫 색인이 느리다.
- 2026-12-04 사용자가 정함: clangd(LLVM 23.1.0)를 직접 고쳐 빌드해서 배경 색인이 PCH를 쓰게 한다 (`decisions.md`).

## 고친 곳 (`tools/clangd-pch/clangd-pch.patch`)
1. `--background-index-pch`: 배경 색인에서만 컴파일 명령의 `-include-pch`와 `-pch-through-header`를 살린다. 열어 둔 파일(편집·자동 완성)은 지금처럼 clangd 자체 방식(preamble)을 쓴다.
2. PCH를 쓰는 파일은 PCH 안 헤더의 심볼을 다시 모으지 않는다. 그 헤더들은 PCH를 만드는 파일(`/Yc`, 보통 pch.cpp)이 PCH 없이 색인할 때 들어간다.
3. PCH를 못 읽으면(낡음, 옵션 다름) 또는 pch.h를 include하지 않는 파일이면 그 파일만 PCH 없이 다시 색인한다. 그래서 PCH가 어긋나도 색인 결과는 같고 느려지기만 한다.
4. `clangd --emit-pch <헤더> <출력> <compile_commands.json 폴더> <소스 파일>`: 그 소스 파일의 컴파일 명령으로 같은 clangd가 PCH를 만든다 (판이 다른 clang으로 만든 PCH는 못 읽으므로). 의존 파일 목록(`<출력>.d`)도 쓴다. 경고는 끄고 오류 한도는 없앤다: 경고를 오류로 바꾸는 설정(`/WX`, `-Werror`)이 있으면 헤더의 경고 하나로 PCH 만들기가 실패했다.
5. `--background-index-priority`가 원래 clangd에서는 배경 색인에 전달되지 않아(`ClangdServer.cpp`) 늘 낮은 우선순위로 돌았다. Windows에서는 낮은 우선순위 스레드가 효율 코어(E코어)로 몰린다. 옵션을 전달하게 고쳤다.
6. 배경 색인에서 오류 한도(드라이버 기본 19개)를 없앤다. 한도를 넘으면 clang이 템플릿 인스턴스화를 멈춰서, 그 뒤 코드의 스마트 포인터·컨테이너를 거친 참조(`p->Target()`)가 빠졌다. 묶음(unity) 파일처럼 한 번역 단위에 오류가 많이 모이는 경우에 생긴다.

## IDE가 하는 일 (`ide-core::pch`)
- clangd가 `--help`에 `--background-index-pch`를 보이면 PCH를 쓴다.
- 컴파일 명령에서 PCH 쓰는 파일을 찾는다: Visual Studio 명령의 `/Yu"pch.h"`(쓰기)·`/Yc"pch.h"`(만들기), `.vcxproj`의 `PrecompiledHeader`·`PrecompiledHeaderFile`(파일별 설정 포함).
- 프로젝트·헤더·컴파일 옵션이 같은 파일끼리 PCH 하나를 만든다. 헤더는 만드는 파일 폴더 → 쓰는 파일 폴더 → 프로젝트 폴더 순으로 찾는다.
- 만드는 파일이 없는 묶음은 한 파일을 PCH 없이 둬서 헤더 심볼이 빠지지 않게 한다.
- 프로젝트 설정이 PCH를 쓰지 않아도, 같은 프로젝트·옵션에서 파일 맨 앞(빈 줄·주석·BOM만 앞에 있음)이 같은 `"헤더"`를 include하는 파일이 3개 이상이면 그 헤더로 색인용 PCH를 만든다 (2026-12-04 사용자 결정 "넓히기"). 헤더는 소스 폴더 → include 경로 순으로 찾은 실제 파일로 묶고, 강제 include가 있는 파일은 뺀다.
- PCH는 컴파일 명령 폴더의 `pch/`에 둔다. clangd 파일, 헤더, 옵션이 같고 의존 파일이 PCH보다 새롭지 않으면 다시 만들지 않는다. 쓰지 않게 된 PCH는 지운다.
- 편집 중 C/C++ 파일을 저장하면, 그 파일 이름이 PCH 의존 목록(`<pch>.d`)에 있고 PCH가 낡았을 때 같은 clangd로 그 PCH를 뒤에서 다시 만든다(`compdb::refresh_pch_after_save`). 헤더와 만들 파일은 `<pch>.key`에서 읽는다. 임시 파일에 만든 뒤 바꿔 넣고, PCH 시각은 만들기 시작한 때로 맞춘다(만드는 중에 저장한 변경도 낡음으로 잡힘). 바꿔 넣지 못하면(예: Windows에서 clangd가 그 PCH를 읽는 중) 옛 PCH를 그대로 두고 다음에 열 때 다시 만든다.
  - 실행 중인 clangd는 저장한 헤더 때문에 다른 파일을 다시 색인하지 않는다(LLVM 23.1.0 `BackgroundIndex`는 컴파일 명령이 바뀔 때만 다시 색인). 그래서 낡은 PCH가 문제 되는 때는 다음에 열 때(지난번 명령을 못 쓰고 PCH부터 다시 만듦)와 세션 중 clangd가 다시 뜰 때다.
- 쓰는 파일의 명령에 `-Xclang -include-pch -Xclang <pch> -Xclang -pch-through-header=<헤더>`를 붙인다. 이 옵션만 달라진 것은 "명령이 바뀐 파일"로 치지 않는다 (색인을 지우지 않음).
- 상태 줄 clangd 설명에 "미리 컴파일된 헤더로 색인: N개".
- 첫 색인(컴파일 명령 폴더에 디스크 색인이 아직 없음)일 때만 clangd를 모든 코어(`-j`)로, 고친 clangd면 `--background-index-priority=normal`로 띄운다. Windows에서는 첫 색인이 끝날 때까지 clangd 프로세스의 전원 조절(EcoQoS)을 끈다: 창을 최소화하면 Windows가 clangd를 E코어로 몰았다. 그 뒤에는 지금처럼 코어 절반·낮은 우선순위.

## 만들고 설치하기
- macOS: `tools/clangd-pch/build-mac.sh` (cmake, ninja 필요). 설치 위치 `~/Library/Application Support/ide/clangd-pch`.
- Windows: `tools\clangd-pch\build-windows.bat` (Visual Studio의 C++·CMake 도구). 설치 위치 `%LOCALAPPDATA%\ide\clangd-pch`. 한글 Windows에서 LLVM 소스를 읽으려고 `/utf-8`을 준다. Windows 기본 메모리 할당기는 잠금 하나에 색인 스레드가 줄을 서서 LLVM에 들어 있는 rpmalloc(`LLVM_ENABLE_RPMALLOC`)을 쓴다.
- 두 스크립트 모두 빌드 폴더에 적용한 패치(`applied.patch`)를 남기고, 패치가 바뀌면 이전 것을 되돌린 뒤 새 것을 적용한다(바뀐 파일만 다시 빌드). 이 기능이 생기기 전에 만든 빌드 폴더는 `applied.patch`가 없으니, 그때 쓴 패치를 `applied.patch`로 복사해 두고 돌린다.
- 빌드 폴더를 바꾸려면 `CLANGD_PCH_WORK`, 설치 위치는 `CLANGD_PCH_DEST`.
- IDE가 clangd를 찾는 순서: 설정한 경로 → 고친 clangd(위 설치 위치) → 앱이 받아 둔 것 → `PATH`.
- 빌드 시간: Apple Silicon 12코어 약 45분.

## 잰 것
- macOS 시험 프로젝트 (STL 헤더 40개 + 프로젝트 헤더를 pch.h에, .cpp 82개, `-j=6`): PCH 없이 9.6초 → PCH 1.3초 (+ PCH 만들기 0.5초). 심볼·참조 결과 같음. pch.h가 바뀐 뒤 낡은 PCH로 열면 모든 파일이 PCH 없이 다시 색인되고 결과 같음(8.8초). pch.h를 include하지 않는 파일도 PCH 없이 색인됨.

- winbox 사용자 프로젝트 복사본 (Visual Studio 명령 59개 파일, 프로젝트 6개 중 ServerCore 16개 파일만 PCH 사용):
  - 첫 색인: PCH 없이 69.8·72.1초 (공식 clangd 72.4초) → PCH 48.0·43.0·48.5초. PCH 만들기 약 4.6~8.2초가 컴파일 명령 만들 때 더 든다(다시 열 때는 의존 파일이 그대로면 0).
  - 참조 찾기 40개 대상: 시험 답 53줄 모두 같음, 놓침·더 나옴 0 (PCH 있을 때와 없을 때 같음).
  - 다시 열기(디스크 색인): 둘 다 약 0.7초.
  - 직접 빌드한 첫 실행 한 번은 298초가 나왔다. 같은 조건으로 다시 재면 70초 안팎이라 일시적인 것으로 본다 (새 실행 파일 첫 검사 등).
- GameServer 파일 대부분도 첫 줄에서 ServerCore의 pch.h를 include하지만 프로젝트 설정이 PCH를 쓰지 않는다 → 위 "첫 줄 include" 규칙으로 색인용 PCH를 쓰게 했다 (`auto-pch`).
- 2026-12-05 winbox, 같은 복사본, 원인 목록 고침 뒤(패치 갱신 + rpmalloc + 첫 색인 모든 코어·보통 우선순위 + 첫 줄 include PCH):
  - PCH 2개(ServerCore, GameServer). 첫 색인 31.3·29.9초 (고치기 전 PCH 43~48초), PCH 만들기 5.5~6.3초.
  - PCH 없이(같은 새 clangd) 46.1초 (고치기 전 70~72초).
  - 참조 찾기 40개 대상: 시험 답 53줄 모두 같음, 놓침·더 나옴 0.
  - 고침마다 따로 재지는 않았다.
- 2026-12-07 macOS 시험 솔루션(파일 13개, PCH 1개): IDE에서 pch.h를 저장하면 PCH 다시 만들기 0.37초. 그 뒤 다시 열면 "지난번 컴파일 명령"으로 0.32초에 clangd 시작(정밀 탐색 준비 0.46초). 같은 변경을 IDE 밖에서 하고 열면(예전과 같음) 컴파일 명령·PCH부터 만들어 0.68초에 시작(0.81초).
- macOS 시험 솔루션(82개 파일)에서 PCH 설정을 지우고 열면 80개 파일이 색인용 PCH를 쓰고 색인 조각 수는 PCH 설정이 있을 때와 같다(995개).

- 오류 한도 확인(macOS 시험): 오류 30개짜리 파일 뒤에 `std::shared_ptr<S> p; p->Target()`를 둔 묶음 파일. Apple clangd는 `Target` 참조 4개 중 3개(스마트 포인터 거친 것 빠짐), 고친 clangd는 4개. 오류가 없으면 Apple clangd도 4개.
- `/WX` 확인(macOS 시험): `-Wall -Werror`와 쓰지 않는 지역 변수가 있는 pch.h. clang으로는 오류, 고친 `--emit-pch`는 성공하고 그 PCH로 색인.

## 라이선스
- 패치는 LLVM 소스의 수정본이라 LLVM 라이선스(Apache-2.0 WITH LLVM-exception)를 따른다.
