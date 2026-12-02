#include "../../Libs/Net/Socket.h"

int main() {
    return Socket::Open(7777) ? 0 : 1;
}
