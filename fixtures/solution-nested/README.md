# solution-nested

`ide-core::solution::plan_open` 시험용 (`docs/sln-open-contract.md` 4장).

- `Server/Game.sln`은 솔루션 폴더 밖의 `..\Libs\Net\Net.vcxproj`를 참조한다 → 이 솔루션을 고르면 루트는 이 폴더.
- `Tools/Tools.sln`은 자기 폴더 안만 참조한다 → 고르면 루트는 `Tools`.
- `ThirdParty/zlib/zlib.sln`은 라이브러리 폴더라 찾기에서 빠진다.
- `Archive/2019/v1/old/Old.sln`은 루트 아래 4단계라 찾기에서 빠진다 (찾는 깊이 3).
