#pragma once

#include "common/Macros.h"

#include <cstdint>

// 클라이언트 -> 서버
DECLARE_PACKET(CS_Login, 1001)
    char account[32];
    char password[64];
END_PACKET()

DECLARE_PACKET(CS_Move, 1002)
    float x;
    float y;
    float z;
END_PACKET()

DECLARE_PACKET(CS_Chat, 1003)
    char message[256];
END_PACKET()

// 서버 -> 클라이언트
DECLARE_PACKET(SC_LoginResult, 2001)
    std::int32_t result;   // 0: 성공, 그 외: 실패 코드
    std::int64_t playerId;
END_PACKET()

DECLARE_PACKET(SC_Chat, 2003)
    std::int64_t senderId;
    char message[256];
END_PACKET()
