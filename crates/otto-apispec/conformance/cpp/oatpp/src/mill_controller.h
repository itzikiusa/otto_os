#pragma once

#include <oatpp/core/macro/codegen.hpp>
#include <oatpp/web/server/api/ApiController.hpp>

#include "dto.h"

#include OATPP_CODEGEN_BEGIN(ApiController)

/// Mounted below the prefix that the constructor gets.
class MillController : public oatpp::web::server::api::ApiController
{
public:
    MillController(const std::shared_ptr<ObjectMapper> &mapper, const oatpp::String &prefix) : ApiController(mapper, prefix) {}

    ENDPOINT_INFO(listMills)
    {
        info->summary = "All mills";
        info->addTag("mills");
        info->queryParams["name"].required = false;
        info->addResponse<List<Object<MillDto>>>(Status::CODE_200, "application/json");
    }
    ENDPOINT("GET", "/mills", listMills, QUERY(Int32, page, "page", 1), QUERY(String, name, "name", ""), HEADER(String, trace, "X-Trace-Id"))
    {
        auto mills = List<Object<MillDto>>::createShared();
        mills->push_back(sample(*page, name + trace));
        return createDtoResponse(Status::CODE_200, mills);
    }

    ENDPOINT_INFO(addMill)
    {
        info->addConsumes<Object<MillDto>>("application/json");
        info->addResponse<Object<MillDto>>(Status::CODE_201, "application/json");
    }
    ENDPOINT("POST", "/mills", addMill, BODY_DTO(Object<MillDto>, mill))
    {
        return createDtoResponse(Status::CODE_201, mill);
    }

    ENDPOINT_INFO(showMill)
    {
        info->addResponse<Object<MillDto>>(Status::CODE_200, "application/json");
        info->addResponse<Object<ErrorDto>>(Status::CODE_404, "application/json");
    }
    ENDPOINT("GET", "/mills/{mill-id}", showMill, PATH(Int64, id, "mill-id"))
    {
        if (id == 0)
        {
            auto error = ErrorDto::createShared();
            error->code = 404;
            error->text = "no such mill";
            return createDtoResponse(Status::CODE_404, error);
        }
        return createDtoResponse(Status::CODE_200, sample(id, "post mill"));
    }

    ENDPOINT("PUT", "/mills/{mill-id}", replaceMill, PATH(Int64, id, "mill-id"), BODY_DTO(Object<MillDto>, mill))
    {
        return createDtoResponse(Status::CODE_200, mill);
    }

    ENDPOINT("DELETE", "/mills/{mill-id}", removeMill, PATH(Int64, id, "mill-id"))
    {
        return createResponse(Status::CODE_204);
    }

    ENDPOINT("PATCH", "/mills/{mill-id}/name", renameMill, PATH(Int64, id, "mill-id"), BODY_STRING(String, name))
    {
        return createResponse(Status::CODE_200, name);
    }

private:
    static Object<MillDto> sample(Int64 id, const String &name)
    {
        auto sail = SailDto::createShared();
        sail->cloth = "linen";
        sail->area = 12.5;
        auto mill = MillDto::createShared();
        mill->id = id;
        mill->name = name;
        mill->stone = 2;
        mill->sails = {sail};
        mill->note = "turning";
        return mill;
    }
};

#include OATPP_CODEGEN_END(ApiController)
