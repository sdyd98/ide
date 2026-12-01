// 오래된 아이템 코드 (CP949로 저장된 파일)
// 예전 Visual Studio 한글 환경에서 만든 파일이라 인코딩이 CP949다.
#include "Common/Macros.h"   // 대소문자가 실제 폴더(common)와 다르다: Windows에선 되고 Linux에선 깨진다

#include <cstdint>

// 아이템 등급
enum class ItemGrade : std::uint8_t {
    Normal = 0,   // 일반
    Rare = 1,     // 희귀
    Legendary = 2 // 전설
};

// 등급별 판매 가격 배율
int SellPriceRate(ItemGrade grade) {
    switch (grade) {
    case ItemGrade::Normal: return 1;
    case ItemGrade::Rare: return 5;
    case ItemGrade::Legendary: return 50;
    }
    return 0; // 여기 오면 안 됨
}
