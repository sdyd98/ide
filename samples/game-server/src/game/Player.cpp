#include "game/Player.h"

#include <algorithm>
#include <utility>

namespace {
constexpr int kMaxHp = 100;
constexpr float kRegenInterval = 5.f;  // 5초마다 체력 1 회복
}  // namespace

Player::Player(std::int64_t id, std::string name) : id_(id), name_(std::move(name)) {}

void Player::Update(float deltaTime) {
    if (IsDead()) {
        return;
    }
    regenTimer_ += deltaTime;
    while (regenTimer_ >= kRegenInterval) {
        regenTimer_ -= kRegenInterval;
        hp_ = std::min(hp_ + 1, kMaxHp);
    }
}

void Player::MoveTo(float x, float y, float z) {
    // TODO: 이동 속도 검사 (스피드핵 방지)
    x_ = x;
    y_ = y;
    z_ = z;
}

void Player::TakeDamage(int amount) {
    hp_ = std::max(hp_ - amount, 0);
}
