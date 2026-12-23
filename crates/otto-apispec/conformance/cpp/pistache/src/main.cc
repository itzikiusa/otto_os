#include <cstdlib>

#include "park.h"

int main()
{
    Pistache::Port port(static_cast<uint16_t>(std::atoi(std::getenv("PORT"))));
    Park park(Pistache::Address(Pistache::Ipv4::loopback(), port));
    park.init(2);
    park.start();
}
