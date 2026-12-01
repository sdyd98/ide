# 샘플 게임 서버 (IDE 시험용)

IDE를 시험하려고 만든 작은 C++ 게임 서버다. 실제로 서비스할 코드가 아니다.
사용자의 실제 게임 서버와 같은 구조를 흉내 낸다.

- Windows: `GameServer.sln` + `GameServer.vcxproj`(+ `.filters`)를 직접 관리
- Linux: `CMakeLists.txt`를 따로 관리
- 두 빌드 설정은 서로 독립이다

## 일부러 넣은 시험 거리

| 파일 | 무엇을 시험하나 |
| :-- | :-- |
| `src/common/Macros.h` | `GAME_API`, `DECLARE_PACKET(...)`, `BEGIN_PACKET_MAP` 같은 매크로. tree-sitter가 선언을 놓치는지 (plan 3-2 매크로 무시 목록) |
| `src/net/PacketHandler.*` | 매크로로 선언된 패킷 핸들러, 흔한 이름(`Send`, `Update`)의 참조 검색 잡음 |
| `src/net/Session.*` | `#ifdef _WIN32` / Linux 분기 (IOCP, epoll). macOS clangd에서 Linux 헤더를 못 찾는 상황 |
| `src/game/Player.*` | UTF-8 한글 주석, 일반 클래스·멤버 탐색 |
| `src/legacy/OldItem.cpp` | **CP949 인코딩 + CRLF** 한글 주석 (plan 3-7 인코딩 감지). `#include "Common/Macros.h"`처럼 **대소문자가 실제 폴더와 다른 include** (Windows·macOS에선 되고 Linux에선 깨짐) |
| `src/legacy/Config.h` | **UTF-8 BOM + CRLF** |
| `src/game/Inventory.cpp` | **`CMakeLists.txt`에만 있고 `.vcxproj`에는 빠진 파일** (plan 3-6 빌드 파일 짝 검사) |
| `GameServer.sln`, `.vcxproj`, `.filters` | Visual Studio가 쓰는 형식 그대로 UTF-8 BOM + CRLF. `/utf-8` 옵션이 없어서 한글 Windows의 MSVC는 BOM 없는 UTF-8 파일을 CP949로 읽는다 (실제 프로젝트에서 흔한 상황) |
| `make_large_file.py` | 실행하면 `src/generated/PacketTable.generated.cpp`(약 10만 줄)를 만든다. 큰 파일 성능 시험용이라 저장소에는 넣지 않는다 |

## 큰 파일 만들기

```sh
python3 samples/game-server/make_large_file.py          # 기본 100,000줄
python3 samples/game-server/make_large_file.py 200000   # 줄 수 지정
```
