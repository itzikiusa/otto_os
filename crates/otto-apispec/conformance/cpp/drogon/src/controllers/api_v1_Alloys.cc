#include "api_v1_Alloys.h"

using namespace api::v1;
using namespace drogon;

void Alloys::list(const HttpRequestPtr &req, Callback &&callback) const
{
    auto page = req->getOptionalParameter<int>("page").value_or(1);
    Json::Value body(Json::arrayValue);
    body.append(page);
    callback(HttpResponse::newHttpJsonResponse(body));
}

void Alloys::create(const HttpRequestPtr &req, Callback &&callback) const
{
    auto json = req->getJsonObject();
    if (!json || !json->isMember("name"))
    {
        auto bad = HttpResponse::newHttpResponse();
        bad->setStatusCode(k400BadRequest);
        callback(bad);
        return;
    }
    AlloyDraft draft{(*json)["name"].asString(), (*json)["carbon"].asDouble()};
    Json::Value body;
    body["name"] = draft.name;
    body["carbon"] = draft.carbon;
    auto resp = HttpResponse::newHttpJsonResponse(body);
    resp->setStatusCode(k201Created);
    callback(resp);
}

void Alloys::show(const HttpRequestPtr &, Callback &&callback, std::string id) const
{
    Json::Value body;
    body["id"] = id;
    callback(HttpResponse::newHttpJsonResponse(body));
}

void Alloys::tests(const HttpRequestPtr &, Callback &&callback, std::string, int, std::string) const
{
    callback(HttpResponse::newHttpResponse());
}
