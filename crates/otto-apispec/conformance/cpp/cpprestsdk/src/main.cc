#include <cpprest/http_listener.h>
#include <cpprest/json.h>

#include <cstdlib>
#include <memory>
#include <mutex>
#include <condition_variable>
#include <vector>

#include "stamp_service.h"

using namespace web;
using namespace web::http;
using web::http::experimental::listener::http_listener;

static void home(http_request request)
{
    if (uri::split_path(request.relative_uri().path()).empty())
        request.reply(status_codes::OK, U("stamp club"));
    else
        request.reply(status_codes::NotFound);
}

static void done(http_request request) { request.reply(status_codes::NoContent); }

static void relabel(http_request request)
{
    request.extract_string(true).then([=](utility::string_t body) { request.reply(status_codes::OK, body); });
}

int main()
{
    const utility::string_t base = U("http://127.0.0.1:") + utility::conversions::to_string_t(std::getenv("PORT"));

    StampService stamps(base);

    http_listener root(base + U("/"));
    root.support(methods::GET, home);

    http_listener label(base + U("/api/v1/label"));
    label.support(methods::PATCH, relabel);

    // Without a method the handler takes everything that has no handler of its own.
    http_listener ping(base + U("/ping"));
    ping.support([](http_request request) { request.reply(status_codes::OK, U("pong")); });

    http_listener cache(base + U("/cache"));
    cache.support(U("PURGE"), done);

    http_listener probe(base + U("/probe"));
    probe.support(methods::OPTIONS, done);
    probe.support(methods::HEAD, done);

    http_listener staff(base + U("/staff/rota"));
    staff.support(methods::GET, [](http_request request) {
        const auto login = request.headers().find(header_names::authorization);
        if (login == request.headers().end() || login->second != U("Bearer letmein"))
        {
            request.reply(status_codes::Unauthorized);
            return;
        }
        request.reply(status_codes::OK, json::value::array({json::value::string(U("Bo"))}));
    });

    std::vector<std::unique_ptr<http_listener>> more;
    for (const utility::string_t side : {U("east"), U("west")})
    {
        more.push_back(std::make_unique<http_listener>(base + U("/sides/") + side));
        more.back()->support(methods::GET, done);
    }
    more.push_back(std::make_unique<http_listener>(base + std::getenv("APP_HOOK_PATH")));
    more.back()->support(methods::POST, done);

    stamps.open().wait();
    for (auto *listener : {&root, &label, &ping, &cache, &probe, &staff})
        listener->open().wait();
    for (auto &listener : more)
        listener->open().wait();

    std::mutex mutex;
    std::unique_lock<std::mutex> lock(mutex);
    std::condition_variable().wait(lock, [] { return false; });
}
