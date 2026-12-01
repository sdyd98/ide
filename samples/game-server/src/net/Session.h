#pragma once

#include "common/Macros.h"

#include <cstdint>
#include <memory>

#ifdef _WIN32
#  include <winsock2.h>
using SocketHandle = SOCKET;
#else
using SocketHandle = int;
#endif

class Player;
class PacketHandler;

// 클라이언트 연결 하나.
class GAME_API Session {
public:
    Session(std::int64_t id, SocketHandle socket);
    ~Session();

    std::int64_t Id() const { return id_; }

    void OnReceive(const char* data, int size);
    void Send(PacketId id, const void* data, int size);
    void Close();

    void AttachPlayer(Player* player);
    Player* GetPlayer() const { return player_; }

private:
    std::int64_t id_;
    SocketHandle socket_;
    Player* player_ = nullptr;
    std::unique_ptr<PacketHandler> handler_;
};
