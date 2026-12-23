#include "park.h"

#include <pistache/serializer/rapidjson.h>

#include <cstdlib>

using namespace Pistache;
using namespace Pistache::Rest;

namespace Pages
{
    void home(const Rest::Request &, Http::ResponseWriter response) { response.send(Http::Code::Ok, "skatepark"); }
    void done(const Rest::Request &, Http::ResponseWriter response) { response.send(Http::Code::No_Content); }
    void asset(const Rest::Request &request, Http::ResponseWriter response)
    {
        Http::serveFile(response, "www/" + request.param(":file").as<std::string>());
    }
    void line(const Rest::Request &request, Http::ResponseWriter response)
    {
        response.send(Http::Code::Ok, request.splatAt(0).as<std::string>() + " " + request.splatAt(1).as<std::string>());
    }
    void lost(const Rest::Request &, Http::ResponseWriter response) { response.send(Http::Code::Not_Found, "lost?"); }
}

static bool loggedIn(const Rest::Request &request, Http::ResponseWriter &response)
{
    const auto header = request.headers().tryGet<Http::Header::Authorization>();
    if (header && header->value() == "Bearer letmein")
        return true;
    response.send(Http::Code::Unauthorized);
    return false;
}

Park::Park(Address address)
    : endpoint(std::make_shared<Http::Endpoint>(address))
    , shop("Skate shop", "1.0")
{
}

void Park::init(size_t threads)
{
    endpoint->init(Http::Endpoint::options().threads(static_cast<int>(threads)).flags(Tcp::Options::ReuseAddr));
    describe();
    setupRoutes();
}

void Park::start()
{
    router.initFromDescription(shop);
    Swagger swagger(shop);
    swagger.uiPath("/doc").uiDirectory("www").apiPath("/shop-api.json").serializer(&Rest::Serializer::rapidJson).install(router);
    endpoint->setHandler(router.handler());
    endpoint->serve();
}

void Park::setupRoutes()
{
    using namespace Rest;

    Routes::Get(router, "/", Routes::bind(&Pages::home));
    ramps.setupRoutes(router);
    Routes::Post(router, "/score/:name/:points?", Routes::bind(&Park::score, this));
    Routes::Get(router, "/lines/*/to/*", Routes::bind(&Pages::line));
    Routes::Options(router, "/probe", Routes::bind(&Pages::done));
    Routes::Head(router, "/probe", Routes::bind(&Pages::done));
    router.get("/static/:file", Routes::bind(&Pages::asset));
    router.addRoute(Http::Method::Get, "/staff/rota", Routes::bind(&Park::rota, this));
    router.del("/staff/people/:name", Routes::bind(&Park::dismiss, this));

    for (const std::string side : {"east", "west"})
        Routes::Get(router, "/sides/" + side, Routes::bind(&Pages::done));

    router.post(std::getenv("APP_HOOK_PATH"), Routes::bind(&Pages::done));

    Routes::Get(router, "/closed", Routes::bind(&Pages::done));
    Routes::Remove(router, Http::Method::Get, "/closed");
    Routes::NotFound(router, Routes::bind(&Pages::lost));
}

void Park::describe()
{
    shop.info().license("Apache", "http://www.apache.org/licenses/LICENSE-2.0");
    shop.schemes(Scheme::Http).produces(MIME(Application, Json)).consumes(MIME(Application, Json));

    shop.route(shop.get("/ready")).bind(&Pages::done).response(Http::Code::No_Content, "Up").hide();

    auto counter = shop.path("/skate-shop");
    auto shelf = counter.path("/boards");
    shelf.route(shop.get(""), "Every board")
        .bind(&Park::boards, this)
        .produces(MIME(Application, Json))
        .response(Http::Code::Ok, "The boards");
    shelf.route(shop.post("/:size"), "Add a board")
        .bind(&Park::addBoard, this)
        .produces(MIME(Application, Json))
        .consumes(MIME(Application, Json))
        .parameter<Type::Integer>("size", "Size of the board")
        .response(Http::Code::Created, "The new board")
        .response(Http::Code::Bad_Request, "Not a size");
}

void Park::score(const Rest::Request &request, Http::ResponseWriter response)
{
    const auto points = request.hasParam(":points") ? request.param(":points").as<std::string>() : "1";
    response.send(Http::Code::Ok, request.param(":name").as<std::string>() + points);
}

void Park::rota(const Rest::Request &request, Http::ResponseWriter response)
{
    if (loggedIn(request, response))
        response.send(Http::Code::Ok, R"(["Bo"])", MIME(Application, Json));
}

void Park::dismiss(const Rest::Request &request, Http::ResponseWriter response)
{
    if (loggedIn(request, response))
        response.send(Http::Code::No_Content);
}

void Park::boards(const Rest::Request &, Http::ResponseWriter response)
{
    response.send(Http::Code::Ok, nlohmann::json::array({{{"size", 8}, {"brand", "x"}}}).dump(), MIME(Application, Json));
}

void Park::addBoard(const Rest::Request &request, Http::ResponseWriter response)
{
    const auto body = nlohmann::json::parse(request.body(), nullptr, false);
    if (body.is_discarded())
    {
        response.send(Http::Code::Bad_Request, "no JSON");
        return;
    }
    const nlohmann::json board = {{"size", request.param(":size").as<int>()}, {"brand", body.at("brand")}};
    response.send(Http::Code::Created, board.dump(), MIME(Application, Json));
}
