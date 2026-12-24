#pragma once

#include <oatpp/core/Types.hpp>
#include <oatpp/core/macro/codegen.hpp>

#include OATPP_CODEGEN_BEGIN(DTO)

class SailDto : public oatpp::DTO
{
    DTO_INIT(SailDto, DTO)

    DTO_FIELD(String, cloth);
    DTO_FIELD(Float64, area);
};

class MillDto : public oatpp::DTO
{
    DTO_INIT(MillDto, DTO)

    DTO_FIELD_INFO(id)
    {
        info->description = "number of the mill";
    }
    DTO_FIELD(Int64, id);
    DTO_FIELD(String, name);
    DTO_FIELD(Int32, stone, "stone_no");
    DTO_FIELD(List<Object<SailDto>>, sails);
    DTO_FIELD(String, note);
};

class ErrorDto : public oatpp::DTO
{
    DTO_INIT(ErrorDto, DTO)

    DTO_FIELD(Int32, code);
    DTO_FIELD(String, text);
};

#include OATPP_CODEGEN_END(DTO)
