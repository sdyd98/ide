#include "net/Session.h"

#include "game/Player.h"
#include "net/PacketHandler.h"

#ifdef _WIN32
#  include <mswsock.h>   // IOCP 확장
#else
#  include <sys/epoll.h> // Linux 전용: macOS에는 없다
#  include <sys/socket.h>
#  include <unistd.h>
#endif

#include <cstring>

namespace {
// 패킷 머리: [크기 2바이트][ID 2바이트]
struct PacketHeader {
    std::uint16_t size;
    PacketId id;
};
}  // namespace

Session::Session(std::int64_t id, SocketHandle socket)
    : id_(id), socket_(socket), handler_(std::make_unique<PacketHandler>(*this)) {}

Session::~Session() {
    Close();
    SAFE_DELETE(player_);
}

void Session::OnReceive(const char* data, int size) {
    // 단순화: 패킷 하나가 통째로 들어왔다고 가정
    if (size < static_cast<int>(sizeof(PacketHeader))) {
        return;
    }
    PacketHeader header{};
    std::memcpy(&header, data, sizeof(header));
    handler_->Dispatch(header.id, data + sizeof(header));
}

void Session::Send(PacketId id, const void* data, int size) {
    PacketHeader header{static_cast<std::uint16_t>(sizeof(PacketHeader) + size), id};
    char buffer[1024];
    std::memcpy(buffer, &header, sizeof(header));
    std::memcpy(buffer + sizeof(header), data, size);
#ifdef _WIN32
    ::send(socket_, buffer, header.size, 0);
#else
    ::send(socket_, buffer, header.size, MSG_NOSIGNAL);
#endif
}

void Session::Close() {
#ifdef _WIN32
    ::closesocket(socket_);
#else
    ::close(socket_);
#endif
}

void Session::AttachPlayer(Player* player) {
    SAFE_DELETE(player_);
    player_ = player;
}
