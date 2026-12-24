#include <cstdlib>

#include "routes.h"

int main()
{
    httplib::Server server;
    addRoutes(server);
    const char *port = std::getenv("PORT");
    return server.listen("127.0.0.1", port ? std::atoi(port) : 8080) ? 0 : 1;
}
