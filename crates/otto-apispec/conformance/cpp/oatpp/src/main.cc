#include <cstdlib>

#include "app.h"

int main()
{
    oatpp::base::Environment::init();
    {
        const char *port = std::getenv("PORT");
        App app;
        app.run(port ? std::atoi(port) : 8080);
    }
    oatpp::base::Environment::destroy();
}
