#include "net/PacketHandler.h"

#include "game/Player.h"
#include "net/Session.h"

#include <cstring>

PacketHandler::PacketHandler(Session& session) : session_(session) {
    RegisterHandlers();
}

BEGIN_PACKET_MAP(PacketHandler)
    ON_PACKET(CS_Login, OnLogin)
    ON_PACKET(CS_Move, OnMove)
    ON_PACKET(CS_Chat, OnChat)
END_PACKET_MAP()

void PacketHandler::Register(PacketId id, std::function<void(const void*)> handler) {
    handlers_[id] = std::move(handler);
}

void PacketHandler::Dispatch(PacketId id, const void* data) {
    auto it = handlers_.find(id);
    if (it == handlers_.end()) {
        // 모르는 패킷: 끊지 않고 무시한다
        return;
    }
    it->second(data);
}

void PacketHandler::Send(PacketId id, const void* data, int size) {
    session_.Send(id, data, size);
}

void PacketHandler::Update(float deltaTime) {
    if (auto* player = session_.GetPlayer()) {
        player->Update(deltaTime);
    }
}

void PacketHandler::OnLogin(const CS_Login& packet) {
    SC_LoginResult result{};
    // TODO: 실제 계정 확인. 지금은 이름이 비어 있지 않으면 통과
    result.result = packet.account[0] != '\0' ? 0 : 1;
    result.playerId = result.result == 0 ? session_.Id() : 0;
    if (result.result == 0) {
        session_.AttachPlayer(new Player(result.playerId, packet.account));
    }
    Send(SC_LoginResult::kId, &result, sizeof(result));
}

void PacketHandler::OnMove(const CS_Move& packet) {
    if (auto* player = session_.GetPlayer()) {
        player->MoveTo(packet.x, packet.y, packet.z);
    }
}

void PacketHandler::OnChat(const CS_Chat& packet) {
    SC_Chat chat{};
    chat.senderId = session_.Id();
    std::strncpy(chat.message, packet.message, sizeof(chat.message) - 1);
    Send(SC_Chat::kId, &chat, sizeof(chat));
}
