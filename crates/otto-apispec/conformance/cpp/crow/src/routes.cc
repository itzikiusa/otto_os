#include <cstdlib>
#include <string>

#include "app.h"

static crow::response ladder(const crow::request &req)
{
    return crow::response(200, "text/plain", crow::method_name(req.method));
}

void addRoutes(App &app)
{
    CROW_ROUTE(app, "/")([] { return "orchard"; });
    CROW_ROUTE(app, "/rows/<uint>/to/<string>")
    ([](unsigned from, std::string to) {
        crow::json::wvalue body;
        body["from"] = from;
        body["to"] = to;
        return body;
    });
    CROW_ROUTE(app, "/files/<path>")([](std::string path) { return path; });

    CROW_ROUTE(app, "/staff/rota").CROW_MIDDLEWARES(app, Login)([] { return 204; });
    CROW_ROUTE(app, "/staff/people/<str>").methods(crow::HTTPMethod::DELETE).CROW_MIDDLEWARES(app, Login)([](std::string) { return 204; });

    CROW_ROUTE(app, "/cache").methods("PURGE"_method)([] { return 204; });
    CROW_ROUTE(app, "/ladder").methods("GET"_method, "POST"_method)(ladder);
    CROW_ROUTE(app, "/probe").methods(crow::HTTPMethod::OPTIONS)([] { return 204; });
    CROW_ROUTE(app, "/old")
    ([](crow::response &res) {
        res.redirect("/");
        res.end();
    });
    CROW_WEBSOCKET_ROUTE(app, "/live").onmessage([](crow::websocket::connection &, const std::string &, bool) {});

    for (const std::string colour : {"red", "green"})
    {
        app.route_dynamic("/baskets/" + colour)([] { return 204; });
    }
    app.route_dynamic(std::getenv("APP_HOOK_PATH")).methods("POST"_method)([] { return 204; });

    CROW_CATCHALL_ROUTE(app)([](crow::response &res) { res.end(); });
}
