#include "routes.h"

#include <drogon/drogon.h>

#include <cstdlib>

using namespace drogon;
using Callback = std::function<void(const HttpResponsePtr &)>;

static void answer(const HttpRequestPtr &, Callback &&callback)
{
    callback(HttpResponse::newHttpResponse(k204NoContent, CT_NONE));
}

void registerRoutes()
{
    app().registerHandler("/", [](const HttpRequestPtr &req, Callback &&callback) {
        auto resp = HttpResponse::newHttpResponse();
        resp->setBody("foundry");
        callback(resp);
    });
    app().registerHandler(paths::kHealth, &answer, {Get, Head});
    app().registerHandler(paths::kApi + "/casts", &answer, {Post, "TokenFilter"});
    app()
        .registerHandler(
            "/moulds/{mould-id}/pour?metal={metal}",
            [](const HttpRequestPtr &req, Callback &&callback, const std::string &mould, const std::string &metal) {
                Json::Value body;
                body["mould"] = mould;
                body["metal"] = metal;
                callback(HttpResponse::newHttpJsonResponse(body));
            },
            {Put})
        .registerHandler("/moulds/{1}", [](const HttpRequestPtr &, Callback &&callback, int id) {
            callback(HttpResponse::newHttpJsonResponse(Json::Value(id)));
        }, {Get, Delete});
    app().registerHandlerViaRegex("/ingots/([0-9]+)", [](const HttpRequestPtr &, Callback &&callback, int) {
        callback(HttpResponse::newHttpResponse());
    }, {Get});

    const char *feed = std::getenv("FEED_PATH");
    app().registerHandler(feed ? feed : "/feed.xml", &answer, {Get});
    app().registerHandler(std::getenv("APP_HOOK_PATH"), &answer, {Post});
}
