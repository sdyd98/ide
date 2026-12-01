#pragma once

// 게임 서버 공용 매크로.
// tree-sitter 같은 구문 분석기는 이런 매크로 때문에 클래스·함수 선언을 놓치기 쉽다.

#ifdef _WIN32
#  ifdef GAME_EXPORTS
#    define GAME_API __declspec(dllexport)
#  else
#    define GAME_API __declspec(dllimport)
#  endif
#else
#  define GAME_API __attribute__((visibility("default")))
#endif

#include <cstdint>

using PacketId = std::uint16_t;

// 패킷 구조체 선언: 이름과 ID를 받아 구조체 머리와 ID 상수를 만든다.
#define DECLARE_PACKET(Name, Id)                     \
    struct Name {                                    \
        static constexpr PacketId kId = (Id);        \
        static const char* TypeName() { return #Name; }

#define END_PACKET() };

// 패킷 ID -> 핸들러 함수 표
#define BEGIN_PACKET_MAP(Owner) \
    void Owner::RegisterHandlers() {
#define ON_PACKET(Packet, Func) \
    Register(Packet::kId, [this](const void* data) { Func(*static_cast<const Packet*>(data)); });
#define END_PACKET_MAP() }

#define SAFE_DELETE(p) do { delete (p); (p) = nullptr; } while (0)
