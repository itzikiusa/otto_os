#pragma once

#include <userver/server/handlers/http_handler_base.hpp>
#include <userver/server/handlers/websocket_handler.hpp>

#include <string>

namespace kiteschool {

/// Answers with an empty body; appended several times under different names.
class Empty final : public userver::server::handlers::HttpHandlerBase {
public:
    using HttpHandlerBase::HttpHandlerBase;

    std::string HandleRequestThrow(
        const userver::server::http::HttpRequest& request,
        userver::server::request::RequestContext&
    ) const override;
};

class Winds final : public userver::server::handlers::HttpHandlerBase {
public:
    static constexpr std::string_view kName = "handler-winds";
    using HttpHandlerBase::HttpHandlerBase;

    std::string HandleRequestThrow(
        const userver::server::http::HttpRequest& request,
        userver::server::request::RequestContext&
    ) const override;
};

class Files final : public userver::server::handlers::HttpHandlerBase {
public:
    static constexpr std::string_view kName = "handler-files";
    using HttpHandlerBase::HttpHandlerBase;

    std::string HandleRequestThrow(
        const userver::server::http::HttpRequest& request,
        userver::server::request::RequestContext&
    ) const override;
};

class Live final : public userver::server::handlers::WebsocketHandlerBase {
public:
    static constexpr std::string_view kName = "handler-live";
    using WebsocketHandlerBase::WebsocketHandlerBase;

    void Handle(userver::websocket::WebSocketConnection& chat, userver::server::request::RequestContext&) const override;
};

}  // namespace kiteschool
