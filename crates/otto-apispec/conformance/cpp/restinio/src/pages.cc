#include "pages.hpp"

#include <restinio/websocket/websocket.hpp>

#include <cstdlib>
#include <filesystem>
#include <string>

#include "comets.hpp"
#include "server.hpp"

namespace rws = restinio::websocket::basic;

static auto done(const restinio::request_handle_t &req, rr::route_params_t)
{
    return req->create_response(restinio::status_no_content()).done();
}

static bool logged_in(const restinio::request_handle_t &req)
{
    const auto login = req->header().opt_value_of(restinio::http_field::authorization);
    return login && *login == "Bearer letmein";
}

std::unique_ptr<router_t> make_pages()
{
    auto router = std::make_unique<router_t>();
    add_comets(*router);

    router->http_get("/", [](auto req, auto) { return req->create_response().set_body("observatory").done(); });

    // Groups without a name.
    router->http_get(R"(/nights/(\d{4})/(\d{2}))", [](const auto &req, const auto &params) {
        const auto year = restinio::cast_to<int>(params[0]);
        const auto month = restinio::cast_to<short>(params[1]);
        return reply(req, restinio::status_ok(), {{"year", year}, {"month", month}});
    });

    router->http_get("/domes/:name?", restinio::path2regex::options_t{}.sensitive(true), [](auto req, auto params) {
        return req->create_response().set_body(params.has("name") ? std::string{params["name"]} : "all").done();
    });

    router->http_get("/assets/:path(.*)", [](auto req, auto params) {
        const auto file = "www/" + std::string{params["path"]};
        if (!std::filesystem::is_regular_file(file))
            return req->create_response(restinio::status_not_found()).done();
        return req->create_response()
            .append_header(restinio::http_field::content_type, "text/plain")
            .set_body(restinio::sendfile(file))
            .done();
    });

    router->http_get("/staff/rota", [](auto req, auto) {
        if (!logged_in(req))
            return req->create_response(restinio::status_unauthorized()).done();
        return reply(req, restinio::status_ok(), nlohmann::json::array({"Bo"}));
    });

    router->http_head("/probe", done);
    router->add_handler(restinio::http_method_options(), "/probe", done);
    router->add_handler(rr::any_of_methods(restinio::http_method_get(), restinio::http_method_post()), "/ping", done);

    for (const std::string side : {"east", "west"})
        router->http_get("/sides/" + side, done);

    router->http_post(std::getenv("APP_HOOK_PATH"), done);

    router->http_get("/live", [](auto req, auto) {
        if (restinio::http_connection_header_t::upgrade != req->header().connection())
            return restinio::request_rejected();
        auto socket = rws::upgrade<traits_t>(*req, rws::activation_t::immediate, [](auto ws, auto message) { ws->send_message(*message); });
        return restinio::request_accepted();
    });

    return router;
}
