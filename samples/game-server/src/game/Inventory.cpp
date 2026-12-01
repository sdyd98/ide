// 이 파일은 CMakeLists.txt에만 들어 있고 GameServer.vcxproj에는 빠져 있다 (일부러).
// IDE의 "빌드 파일 짝 검사"(plan 3-6)가 이걸 찾아내야 한다.

#include <cstdint>
#include <vector>

struct Item {
    std::int32_t templateId;
    std::int32_t count;
};

class Inventory {
public:
    bool Add(const Item& item) {
        if (items_.size() >= kMaxSlots) {
            return false;  // 가방이 가득 참
        }
        items_.push_back(item);
        return true;
    }

private:
    static constexpr std::size_t kMaxSlots = 40;
    std::vector<Item> items_;
};
