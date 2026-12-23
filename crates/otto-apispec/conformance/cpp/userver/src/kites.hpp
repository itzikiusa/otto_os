#pragma once

#include <userver/server/handlers/http_handler_base.hpp>
#include <userver/server/handlers/http_handler_json_base.hpp>

#include <string>
#include <vector>

namespace kiteschool {

namespace handlers = userver::server::handlers;
namespace json = userver::formats::json;

struct Line {
    std::string colour;
    double length{};
};

struct Kite {
    int id{};
    std::string name;
    int hall_no{};
    std::vector<Line> lines;
};

class Kites final : public handlers::HttpHandlerJsonBase {
public:
    static constexpr std::string_view kName = "handler-kites";
    using HttpHandlerJsonBase::HttpHandlerJsonBase;

    Value HandleRequestJsonThrow(const HttpRequest& request, const Value& body, RequestContext&) const override;
};

class OneKite final : public handlers::HttpHandlerJsonBase {
public:
    static constexpr std::string_view kName = "handler-kite";
    using HttpHandlerJsonBase::HttpHandlerJsonBase;

    Value HandleRequestJsonThrow(const HttpRequest& request, const Value& body, RequestContext&) const override;
};

class KiteName final : public handlers::HttpHandlerBase {
public:
    static constexpr std::string_view kName = "handler-kite-name";
    using HttpHandlerBase::HttpHandlerBase;

    std::string HandleRequestThrow(
        const userver::server::http::HttpRequest& request,
        userver::server::request::RequestContext&
    ) const override;
};

class KitePhoto final : public handlers::HttpHandlerBase {
public:
    static constexpr std::string_view kName = "handler-kite-photo";
    using HttpHandlerBase::HttpHandlerBase;

    std::string HandleRequestThrow(
        const userver::server::http::HttpRequest& request,
        userver::server::request::RequestContext&
    ) const override;
};

}  // namespace kiteschool
