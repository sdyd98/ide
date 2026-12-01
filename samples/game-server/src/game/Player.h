#pragma once

#include "common/Macros.h"

#include <cstdint>
#include <string>

// 접속한 플레이어 한 명.
// 위치와 체력만 가진 단순한 형태다.
class GAME_API Player {
public:
    Player(std::int64_t id, std::string name);

    std::int64_t Id() const { return id_; }
    const std::string& Name() const { return name_; }

    // 매 틱 호출: 이동 보간, 체력 회복
    void Update(float deltaTime);

    void MoveTo(float x, float y, float z);
    void TakeDamage(int amount);
    bool IsDead() const { return hp_ <= 0; }

private:
    std::int64_t id_;
    std::string name_;
    float x_ = 0.f, y_ = 0.f, z_ = 0.f;
    int hp_ = 100;
    float regenTimer_ = 0.f;
};
