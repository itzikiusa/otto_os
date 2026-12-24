#include <drogon/drogon.h>

#include "routes.h"

int main()
{
    registerRoutes();
    drogon::app().addListener("127.0.0.1", 8848).run();
}
