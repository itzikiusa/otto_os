#include "ramps.h"

using namespace Pistache;
using namespace Pistache::Rest;
using nlohmann::json;

static const std::string base = "/api/v1/ramps";

static Ramp sample(int id, const std::string &name)
{
    return {id, name, 2, {{"red", 2.5}}, "n"};
}

static void sendJson(Http::ResponseWriter &response, Http::Code code, const json &body)
{
    response.send(code, body.dump(), MIME(Application, Json));
}

void RampController::setupRoutes(Router &router)
{
    Routes::Get(router, base, Routes::bind(&RampController::list, this));
    Routes::Post(router, base, Routes::bind(&RampController::create, this));
    Routes::Get(router, base + "/:id", Routes::bind(&RampController::show, this));
    Routes::Put(router, base + "/:id", Routes::bind(&RampController::replace, this));
    Routes::Patch(router, base + "/:id/name", Routes::bind(&RampController::rename, this));
    Routes::Delete(router, base + "/:id", Routes::bind(&RampController::remove, this));
}

void RampController::list(const Rest::Request &request, Http::ResponseWriter response)
{
    const auto page = request.query().get("page").value_or("1");
    const auto name = request.query().get("name");
    const auto trace = request.headers().tryGetRaw("X-Trace-Id");
    auto ramp = sample(std::stoi(page), name.value_or("Bo"));
    if (trace)
        ramp.note = trace->value();
    sendJson(response, Http::Code::Ok, json::array({ramp}));
}

void RampController::create(const Rest::Request &request, Http::ResponseWriter response)
{
    const auto ramp = json::parse(request.body(), nullptr, false);
    if (ramp.is_discarded())
    {
        sendJson(response, Http::Code::Bad_Request, {{"code", 400}, {"text", "no JSON"}});
        return;
    }
    sendJson(response, Http::Code::Created, ramp.get<Ramp>());
}

void RampController::show(const Rest::Request &request, Http::ResponseWriter response)
{
    const auto id = request.param(":id").as<int>();
    if (id == 0)
    {
        sendJson(response, Http::Code::Not_Found, {{"code", 404}, {"text", "no such ramp"}});
        return;
    }
    sendJson(response, Http::Code::Ok, sample(id, "Bo"));
}

void RampController::replace(const Rest::Request &request, Http::ResponseWriter response)
{
    auto ramp = json::parse(request.body()).get<Ramp>();
    ramp.id = request.param(":id").as<int>();
    sendJson(response, Http::Code::Ok, ramp);
}

void RampController::rename(const Rest::Request &request, Http::ResponseWriter response)
{
    const auto body = json::parse(request.body());
    response.send(Http::Code::Ok, body.at("name").get<std::string>(), MIME(Text, Plain));
}

void RampController::remove(const Rest::Request &, Http::ResponseWriter response)
{
    response.send(Http::Code::No_Content);
}
