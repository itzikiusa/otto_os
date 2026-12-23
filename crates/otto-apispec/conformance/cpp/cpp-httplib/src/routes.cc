#include "routes.h"

#include <cstdlib>
#include <nlohmann/json.hpp>

using httplib::Request;
using httplib::Response;
using json = nlohmann::json;

namespace
{
void done(const Request &, Response &res)
{
    res.status = 204;
}

/// Everything below /staff needs a login.
httplib::Server::HandlerResponse login(const Request &req, Response &res)
{
    if (req.path.rfind("/staff/", 0) == 0 && req.get_header_value("Authorization") != "Bearer letmein")
    {
        res.set_header("WWW-Authenticate", "Bearer");
        res.status = httplib::StatusCode::Unauthorized_401;
        return httplib::Server::HandlerResponse::Handled;
    }
    return httplib::Server::HandlerResponse::Unhandled;
}
}  // namespace

void addRoutes(httplib::Server &server)
{
    server.set_pre_routing_handler(login);
    server.Get("/", [](const Request &, Response &res) { res.set_content("aviary", "text/plain"); });
    addBirds(server, kApi + "/birds");

    // A regular expression as the path.
    server.Get(R"(/perches/([0-9]+))", [](const Request &req, Response &res) { res.set_content(req.matches[1].str(), "text/plain"); });

    server
        .Get("/flights/:from/to/:to",
             [](const Request &req, Response &res) {
                 json body = {{"from", req.path_params.at("from")}, {"to", req.path_params.at("to")}};
                 res.set_content(body.dump(), "application/json");
             })
        .Get("/staff/rota", done)
        .Delete("/staff/people/:name", done);

    server.Options("/probe", done);
    server.Get("/feed", [](const Request &, Response &res) {
        res.set_chunked_content_provider("text/plain", [](size_t, httplib::DataSink &sink) {
            sink.write("tick", 4);
            sink.done();
            return true;
        });
    });
    server.Get("/old", [](const Request &, Response &res) { res.set_redirect("/"); });
    server.WebSocket("/live", [](const Request &, httplib::ws::WebSocket &) {});
    server.set_mount_point("/assets", "./www");
    for (const std::string side : {"east", "west"})
    {
        server.Get("/sides/" + side, done);
    }
    server.Post(std::getenv("APP_HOOK_PATH"), done);
}
