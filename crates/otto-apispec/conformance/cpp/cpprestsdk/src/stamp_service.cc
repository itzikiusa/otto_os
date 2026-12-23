#include "stamp_service.h"

#include <functional>

using namespace web;
using namespace web::http;
using namespace web::http::experimental::listener;

static json::value sample(int id, const utility::string_t &name)
{
    json::value perforation;
    perforation[U("colour")] = json::value::string(U("red"));
    perforation[U("width")] = json::value::number(2.5);

    json::value stamp;
    stamp[U("id")] = json::value::number(id);
    stamp[U("name")] = json::value::string(name);
    stamp[U("album_no")] = json::value::number(2);
    stamp[U("perforations")] = json::value::array({perforation});
    return stamp;
}

static json::value problem(int code, const utility::string_t &text)
{
    return json::value::object({{U("code"), json::value::number(code)}, {U("text"), json::value::string(text)}});
}

StampService::StampService(const utility::string_t &base)
    : listener(uri_builder(base).append_path(U("/api/v1/stamps")).to_uri())
{
    listener.support(methods::GET, std::bind(&StampService::handleGet, this, std::placeholders::_1));
    listener.support(methods::POST, std::bind(&StampService::handlePost, this, std::placeholders::_1));
    listener.support(methods::PUT, std::bind(&StampService::handlePut, this, std::placeholders::_1));
    listener.support(methods::DEL, std::bind(&StampService::handleDelete, this, std::placeholders::_1));
}

void StampService::handleGet(http_request request)
{
    const auto paths = uri::split_path(uri::decode(request.relative_uri().path()));
    if (paths.empty())
    {
        const auto query = uri::split_query(request.request_uri().query());
        const auto page = query.find(U("page"));
        const auto name = query.find(U("name"));
        auto stamp = sample(page == query.end() ? 1 : std::stoi(page->second), name == query.end() ? U("Bo") : name->second);
        const auto trace = request.headers().find(U("X-Trace-Id"));
        if (trace != request.headers().end())
            stamp[U("name")] = json::value::string(stamp[U("name")].as_string() + trace->second);
        request.reply(status_codes::OK, json::value::array({stamp}));
        return;
    }
    if (paths.size() == 1 && paths[0] == U("search"))
    {
        request.reply(status_codes::OK, U("nothing"));
        return;
    }
    if (paths.size() > 1 || paths[0] == U("0"))
    {
        request.reply(status_codes::NotFound, problem(404, U("no such stamp")));
        return;
    }
    request.reply(status_codes::OK, sample(std::stoi(paths[0]), U("Bo")));
}

void StampService::handlePost(http_request request)
{
    if (!uri::split_path(request.relative_uri().path()).empty())
    {
        request.reply(status_codes::MethodNotAllowed);
        return;
    }
    request.extract_json()
        .then([=](json::value body) {
            json::value stamp;
            stamp[U("id")] = json::value::number(body.at(U("id")).as_integer());
            stamp[U("name")] = json::value::string(body.at(U("name")).as_string());
            stamp[U("album_no")] = json::value::number(body.at(U("album_no")).as_integer());
            request.reply(status_codes::Created, stamp);
        })
        .then([=](pplx::task<void> work) {
            try
            {
                work.get();
            }
            catch (const std::exception &)
            {
                request.reply(status_codes::BadRequest, problem(400, U("not a stamp")));
            }
        });
}

void StampService::handlePut(http_request request)
{
    const auto paths = uri::split_path(request.relative_uri().path());
    if (paths.size() != 1 || paths[0] == U("search"))
    {
        request.reply(status_codes::MethodNotAllowed);
        return;
    }
    try
    {
        const auto body = request.extract_json().get();
        auto stamp = sample(std::stoi(paths[0]), body.at(U("name")).as_string());
        stamp[U("album_no")] = body.at(U("album_no"));
        request.reply(status_codes::OK, stamp);
    }
    catch (const std::exception &)
    {
        request.reply(status_codes::BadRequest, problem(400, U("not a stamp")));
    }
}

void StampService::handleDelete(http_request request)
{
    const auto paths = uri::split_path(request.relative_uri().path());
    request.reply(paths.size() == 1 && paths[0] != U("search") ? status_codes::NoContent : status_codes::MethodNotAllowed);
}
