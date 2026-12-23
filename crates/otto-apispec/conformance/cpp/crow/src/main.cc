#include <cstdlib>

#include "app.h"

int main()
{
    App app;
    addRoutes(app);
    crow::Blueprint api("api/v1");
    crow::Blueprint trees("trees");
    addTrees(trees);
    CROW_BP_ROUTE(api, "/rows")([] { return 204; });
    api.register_blueprint(trees);
    app.register_blueprint(api);

    const char *port = std::getenv("PORT");
    app.loglevel(crow::LogLevel::Warning).bindaddr("127.0.0.1").port(port ? std::atoi(port) : 8080).concurrency(2).run();
}
