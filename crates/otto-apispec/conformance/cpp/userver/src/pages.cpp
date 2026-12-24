#include "pages.hpp"

namespace kiteschool {

using userver::server::http::HttpRequest;
using userver::server::request::RequestContext;

std::string Empty::HandleRequestThrow(const HttpRequest& request, RequestContext&) const {
    request.SetResponseStatus(userver::server::http::HttpStatus::kNoContent);
    return {};
}

std::string Winds::HandleRequestThrow(const HttpRequest& request, RequestContext&) const {
    return request.GetPathArg("from") + "-" + request.GetPathArg("to");
}

std::string Files::HandleRequestThrow(const HttpRequest& request, RequestContext&) const { return request.GetPathArg(0); }

void Live::Handle(userver::websocket::WebSocketConnection& chat, RequestContext&) const {
    userver::websocket::Message message;
    chat.Recv(message);
    chat.Send(message);
}

}  // namespace kiteschool
