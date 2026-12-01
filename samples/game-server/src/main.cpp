#include "net/Session.h"

#include <chrono>
#include <cstdio>
#include <thread>

int main() {
    std::printf("게임 서버 시작\n");

    // 단순화한 메인 루프: 실제 서버는 IOCP(Windows) / epoll(Linux)로 접속을 받는다.
    constexpr auto kTick = std::chrono::milliseconds(50);  // 20틱
    for (int tick = 0; tick < 3; ++tick) {
        std::this_thread::sleep_for(kTick);
    }

    std::printf("게임 서버 종료\n");
    return 0;
}
