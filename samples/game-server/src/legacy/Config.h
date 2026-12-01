#pragma once

// 서버 설정값 (UTF-8 BOM + CRLF로 저장된 파일)
namespace config {
constexpr int kMaxSessions = 5000;      // 최대 동시 접속
constexpr int kTickRate = 20;           // 초당 틱
constexpr const char* kServerName = "테스트 서버";
}  // namespace config
