#pragma once

#include <oatpp/core/macro/codegen.hpp>
#include <oatpp/web/server/api/ApiController.hpp>
#include <oatpp/web/server/handler/AuthorizationHandler.hpp>

#include OATPP_CODEGEN_BEGIN(ApiController)

class TokenHandler : public oatpp::web::server::handler::BearerAuthorizationHandler
{
public:
    TokenHandler() : BearerAuthorizationHandler("windmill") {}

    std::shared_ptr<AuthorizationObject> authorize(const oatpp::String &token) override
    {
        return token == "letmein" ? BearerAuthorizationHandler::authorize(token) : nullptr;
    }
};

class YardController : public oatpp::web::server::api::ApiController
{
public:
    explicit YardController(const std::shared_ptr<ObjectMapper> &mapper) : ApiController(mapper)
    {
        setDefaultAuthorizationHandler(std::make_shared<TokenHandler>());
    }

    static std::shared_ptr<YardController> createShared(const std::shared_ptr<ObjectMapper> &mapper)
    {
        return std::make_shared<YardController>(mapper);
    }

    ENDPOINT("GET", "/", home)
    {
        return createResponse(Status::CODE_200, "windmill");
    }

    ENDPOINT("GET", "/files/*", files, REQUEST(std::shared_ptr<IncomingRequest>, request))
    {
        return createResponse(Status::CODE_200, request->getPathTail());
    }

    ENDPOINT("HEAD", "probe", probe)
    {
        return createResponse(Status::CODE_204);
    }

    ENDPOINT("PURGE", "/cache", purge)
    {
        return createResponse(Status::CODE_204);
    }

    ADD_CORS(roads, "*", "GET, POST")
    ENDPOINT("GET", "/roads/{from}/to/{to}", roads, PATH(String, from), PATH(UInt32, to))
    {
        return createResponse(Status::CODE_200, from + "-" + oatpp::utils::conversion::uint32ToStr(to));
    }

    ENDPOINT_INFO(rota)
    {
        info->addSecurityRequirement("bearer_auth");
    }
    ENDPOINT("GET", "/staff/rota", rota, AUTHORIZATION(std::shared_ptr<oatpp::web::server::handler::DefaultBearerAuthorizationObject>, who))
    {
        return createResponse(Status::CODE_200, who->token);
    }

    ENDPOINT_INFO(dismiss)
    {
        info->addSecurityRequirement("bearer_auth");
    }
    ENDPOINT("DELETE", "/staff/people/{name}", dismiss, PATH(String, name),
             AUTHORIZATION(std::shared_ptr<oatpp::web::server::handler::DefaultBearerAuthorizationObject>, who))
    {
        return createResponse(Status::CODE_204);
    }
};

#include OATPP_CODEGEN_END(ApiController)
