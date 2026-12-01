#pragma once

#include "common/Macros.h"
#include "net/Packets.h"

#include <functional>
#include <unordered_map>

class Session;

// 세션 하나에 붙어서 받은 패킷을 핸들러로 보낸다.
class GAME_API PacketHandler {
public:
    explicit PacketHandler(Session& session);

    void RegisterHandlers();
    void Dispatch(PacketId id, const void* data);

    // 흔한 이름: 참조 검색에서 잡음이 많이 섞이는 함수
    void Send(PacketId id, const void* data, int size);
    void Update(float deltaTime);

private:
    void Register(PacketId id, std::function<void(const void*)> handler);

    void OnLogin(const CS_Login& packet);
    void OnMove(const CS_Move& packet);
    void OnChat(const CS_Chat& packet);

    Session& session_;
    std::unordered_map<PacketId, std::function<void(const void*)>> handlers_;
};
