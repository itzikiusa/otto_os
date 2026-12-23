#include "app.h"

#include <oatpp-swagger/Controller.hpp>
#include <oatpp/network/Server.hpp>
#include <oatpp/network/tcp/server/ConnectionProvider.hpp>
#include <oatpp/parser/json/mapping/ObjectMapper.hpp>
#include <oatpp/web/server/HttpConnectionHandler.hpp>

#include <cstdlib>

#include "mill_controller.h"
#include "yard_controller.h"

namespace
{
class Hook : public oatpp::web::server::HttpRequestHandler
{
public:
    std::shared_ptr<OutgoingResponse> handle(const std::shared_ptr<IncomingRequest> &) override
    {
        return OutgoingResponse::createShared(Status::CODE_204, nullptr);
    }
};
}  // namespace

App::App() : router(oatpp::web::server::HttpRouter::createShared())
{
    auto mapper = oatpp::parser::json::mapping::ObjectMapper::createShared();
    auto mills = std::make_shared<MillController>(mapper, "/api/v1");
    auto yard = YardController::createShared(mapper);

    router->addController(mills);
    router->addController(yard);
    endpoints.append(mills->getEndpoints());
    endpoints.append(yard->getEndpoints());

    auto info = oatpp::swagger::DocumentInfo::Builder().setTitle("windmill").setVersion("1").addSecurityScheme("bearer_auth", oatpp::swagger::DocumentInfo::SecuritySchemeBuilder::DefaultBearerAuthorizationSecurityScheme("opaque")).build();
    auto resources = oatpp::swagger::Resources::loadResources(OATPP_SWAGGER_RES_PATH);
    router->addController(oatpp::swagger::Controller::createShared(endpoints, info, resources));

    // Routes without a controller.
    for (const char *side : {"/sides/east", "/sides/west"})
        router->route("GET", side, std::make_shared<Hook>());
    router->route("POST", std::getenv("APP_HOOK_PATH"), std::make_shared<Hook>());
}

void App::run(int port)
{
    auto connections = oatpp::network::tcp::server::ConnectionProvider::createShared({"127.0.0.1", static_cast<v_uint16>(port), oatpp::network::Address::IP_4});
    auto handler = oatpp::web::server::HttpConnectionHandler::createShared(router);
    oatpp::network::Server(connections, handler).run();
}
