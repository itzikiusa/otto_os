#include "kites.hpp"

#include <userver/formats/json.hpp>
#include <userver/formats/parse/common_containers.hpp>
#include <userver/formats/serialize/common_containers.hpp>

namespace kiteschool {

using userver::server::http::HttpMethod;
using userver::server::http::HttpStatus;

namespace {

Kite Sample(int id, std::string name) { return {id, std::move(name), 2, {{"red", 2.5}}}; }

json::Value Problem(int code, std::string text) { return json::MakeObject("code", code, "text", std::move(text)); }

}  // namespace

Line Parse(const json::Value& value, userver::formats::parse::To<Line>) {
    return {value["colour"].As<std::string>(), value["length"].As<double>()};
}

Kite Parse(const json::Value& value, userver::formats::parse::To<Kite>) {
    return {
        value["id"].As<int>(),
        value["name"].As<std::string>(),
        value["hall_no"].As<int>(),
        value["lines"].As<std::vector<Line>>()
    };
}

json::Value Serialize(const Line& line, userver::formats::serialize::To<json::Value>) {
    return json::MakeObject("colour", line.colour, "length", line.length);
}

json::Value Serialize(const Kite& kite, userver::formats::serialize::To<json::Value>) {
    json::ValueBuilder builder;
    builder["id"] = kite.id;
    builder["name"] = kite.name;
    builder["hall_no"] = kite.hall_no;
    builder["lines"] = kite.lines;
    return builder.ExtractValue();
}

Kites::Value Kites::HandleRequestJsonThrow(const HttpRequest& request, const Value& body, RequestContext&) const {
    if (request.GetMethod() == HttpMethod::kPost) {
        request.SetResponseStatus(HttpStatus::kCreated);
        return json::ValueBuilder{body.As<Kite>()}.ExtractValue();
    }

    const auto& page = request.GetArg("page");
    auto name = request.HasArg("name") ? request.GetArg("name") : std::string{"Bo"};
    name += request.GetHeader("X-Trace-Id");
    json::ValueBuilder list{json::Type::kArray};
    list.PushBack(Sample(page.empty() ? 1 : std::stoi(page), std::move(name)));
    return list.ExtractValue();
}

OneKite::Value OneKite::HandleRequestJsonThrow(const HttpRequest& request, const Value& body, RequestContext&) const {
    const auto id = std::stoi(request.GetPathArg("kite_id"));
    switch (request.GetMethod()) {
        case HttpMethod::kPut: {
            auto kite = body.As<Kite>();
            kite.id = id;
            return json::ValueBuilder{kite}.ExtractValue();
        }
        case HttpMethod::kDelete:
            return {};
        default:
            if (id == 0) {
                request.SetResponseStatus(HttpStatus::kNotFound);
                return Problem(404, "no such kite");
            }
            return json::ValueBuilder{Sample(id, "Bo")}.ExtractValue();
    }
}

std::string KiteName::HandleRequestThrow(
    const userver::server::http::HttpRequest& request,
    userver::server::request::RequestContext&
) const {
    return request.GetArg("name");
}

std::string KitePhoto::HandleRequestThrow(
    const userver::server::http::HttpRequest& request,
    userver::server::request::RequestContext&
) const {
    if (!request.HasFormDataArg("photo")) {
        request.SetResponseStatus(HttpStatus::kBadRequest);
        return "no photo";
    }
    return std::to_string(request.GetFormDataArg("photo").value.size());
}

}  // namespace kiteschool
