"""큰 C++ 파일을 만든다 (IDE 성능 시험용).

사용: python3 make_large_file.py [줄 수]   (기본 100000)
결과: src/generated/PacketTable.generated.cpp  (저장소에는 넣지 않는다)
"""

import pathlib
import sys

target_lines = int(sys.argv[1]) if len(sys.argv) > 1 else 100_000
out = pathlib.Path(__file__).parent / "src" / "generated" / "PacketTable.generated.cpp"
out.parent.mkdir(parents=True, exist_ok=True)

lines = [
    "// 자동 생성 파일: 직접 고치지 말 것",
    "#include <cstdint>",
    "",
    "namespace generated {",
    "",
]
i = 0
while len(lines) < target_lines - 2:
    lines += [
        f"// 패킷 {i}: 한글 주석이 섞인 줄",
        f"struct Packet{i} {{ std::int32_t id = {i}; float value = {i}.5f; }};",
        f"inline std::int32_t Handle{i}(const Packet{i}& p) {{ return p.id * 2 + {i % 7}; }}",
        "",
    ]
    i += 1
lines += ["}  // namespace generated", ""]

# 자르지 않는다 (닫는 `}`가 잘리면 C1075). 줄 수는 지정한 것보다 최대 몇 줄 많을 수 있다.
out.write_text("\n".join(lines), encoding="utf-8")
print(f"{out} ({len(lines)}줄, {out.stat().st_size // 1024} KB)")
