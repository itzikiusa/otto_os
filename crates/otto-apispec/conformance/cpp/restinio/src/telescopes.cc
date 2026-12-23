#include "telescopes.hpp"

#include "comets.hpp"

namespace epr = restinio::router::easy_parser_router;

std::unique_ptr<rr::easy_parser_router_t> make_telescopes()
{
    auto router = std::make_unique<rr::easy_parser_router_t>();
    const auto number = epr::non_negative_decimal_number_p<int>();

    router->http_get(epr::path_to_params("/telescopes"), [](const restinio::request_handle_t &req) {
        return reply(req, restinio::status_ok(), nlohmann::json::array({{{"number", 1}, {"mirror", 2.5}}}));
    });
    router->http_post(epr::path_to_params("/telescopes"), [](const restinio::request_handle_t &req) {
        const auto body = nlohmann::json::parse(req->body(), nullptr, false);
        if (body.is_discarded())
            return req->create_response(restinio::status_bad_request()).done();
        return reply(req, restinio::status_created(), {{"number", 2}, {"mirror", body.at("mirror").get<double>()}});
    });
    router->http_get(epr::path_to_params("/telescopes/", number), [](const restinio::request_handle_t &req, int which) {
        return reply(req, restinio::status_ok(), {{"number", which}, {"mirror", 2.5}});
    });
    router->http_get(
        epr::path_to_params("/telescopes/", number, "/lenses/", epr::path_fragment_p() >> epr::unescape()),
        [](const restinio::request_handle_t &req, int which, const std::string &lens) {
            return req->create_response().set_body(std::to_string(which) + lens).done();
        });
    router->add_handler(restinio::http_method_delete(), epr::path_to_tuple("/telescopes/", number),
                        [](const restinio::request_handle_t &req, const auto &) {
                            return req->create_response(restinio::status_no_content()).done();
                        });
    return router;
}
