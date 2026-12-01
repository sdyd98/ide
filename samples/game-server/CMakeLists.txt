cmake_minimum_required(VERSION 3.20)
project(GameServer CXX)

set(CMAKE_CXX_STANDARD 17)
set(CMAKE_CXX_STANDARD_REQUIRED ON)
set(CMAKE_EXPORT_COMPILE_COMMANDS ON)

# Linux 빌드 전용. Windows는 GameServer.sln을 따로 관리한다.
add_executable(GameServer
    src/main.cpp
    src/net/Session.cpp
    src/net/PacketHandler.cpp
    src/game/Player.cpp
    src/game/Inventory.cpp
    src/legacy/OldItem.cpp
)

target_include_directories(GameServer PRIVATE src)
target_compile_definitions(GameServer PRIVATE GAME_EXPORTS)
