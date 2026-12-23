#pragma once
#include <nlohmann/json.hpp>
#include <restinio/core.hpp>

#include <memory>
#include <string>
#include <vector>

namespace rr = restinio::router;
using router_t = rr::express_router_t<>;

struct tail_t
{
    std::string colour;
    double length;
    NLOHMANN_DEFINE_TYPE_INTRUSIVE(tail_t, colour, length)
};

struct comet_t
{
    int id;
    std::string name;
    int sky_no;
    std::vector<tail_t> tails;
    std::string note;
    NLOHMANN_DEFINE_TYPE_INTRUSIVE(comet_t, id, name, sky_no, tails, note)
};

template <typename Request>
auto reply(const Request &req, restinio::http_status_line_t status, const nlohmann::json &body)
{
    return req->create_response(std::move(status))
        .append_header(restinio::http_field::content_type, "application/json")
        .set_body(body.dump())
        .done();
}

class comets_handler_t
{
public:
    auto on_list(const restinio::request_handle_t &req, rr::route_params_t) const
    {
        const auto query = restinio::parse_query(req->header().query());
        const auto page = restinio::value_or<int>(query, "page", 1);
        auto comet = sample(page);
        if (query.has("name"))
            comet.name = restinio::cast_to<std::string>(query["name"]);
        if (const auto trace = req->header().opt_value_of("X-Trace-Id"))
            comet.note = std::string{*trace};
        return reply(req, restinio::status_ok(), nlohmann::json::array({comet}));
    }

    auto on_create(const restinio::request_handle_t &req, rr::route_params_t)
    {
        const auto body = nlohmann::json::parse(req->body(), nullptr, false);
        if (body.is_discarded())
            return reply(req, restinio::status_bad_request(), {{"code", 400}, {"text", "no JSON"}});
        return reply(req, restinio::status_created(), body.get<comet_t>());
    }

    auto on_show(const restinio::request_handle_t &req, rr::route_params_t params) const
    {
        const auto id = restinio::cast_to<int>(params["id"]);
        if (id == 0)
            return reply(req, restinio::status_not_found(), {{"code", 404}, {"text", "no such comet"}});
        return reply(req, restinio::status_ok(), sample(id));
    }

    auto on_replace(const restinio::request_handle_t &req, rr::route_params_t params)
    {
        const auto body = nlohmann::json::parse(req->body(), nullptr, false);
        if (body.is_discarded())
            return reply(req, restinio::status_bad_request(), {{"code", 400}, {"text", "no JSON"}});
        auto comet = body.get<comet_t>();
        comet.id = restinio::cast_to<int>(params["id"]);
        return reply(req, restinio::status_ok(), comet);
    }

    auto on_remove(const restinio::request_handle_t &req, rr::route_params_t)
    {
        return req->create_response(restinio::status_no_content()).done();
    }

    auto on_rename(const restinio::request_handle_t &req, rr::route_params_t)
    {
        const auto form = restinio::parse_query(req->body());
        return req->create_response()
            .append_header(restinio::http_field::content_type, "text/plain")
            .set_body(restinio::value_or<std::string>(form, "name", ""))
            .done();
    }

private:
    static comet_t sample(int id) { return {id, "Bo", 2, {{"red", 2.5}}, "n"}; }
};

void add_comets(router_t &router);
