#pragma once

#include <drogon/HttpController.h>

namespace api::v1
{
struct AlloyDraft
{
    std::string name;
    double carbon{0};
};

/// METHOD_ADD puts the namespace and the class name in front: /api/v1/Alloys.
class Alloys : public drogon::HttpController<Alloys>
{
  public:
    METHOD_LIST_BEGIN
    METHOD_ADD(Alloys::list, "/", drogon::Get);
    METHOD_ADD(Alloys::create, "", drogon::Post, "TokenFilter");
    METHOD_ADD(Alloys::show, "/{id}", drogon::Get);
    METHOD_ADD(Alloys::tests, "/{id}/tests/{testNo}?unit={unit}", drogon::Get, drogon::Options);
    ADD_METHOD_TO(Alloys::show, "/alloy-of-the-day/{id}", drogon::Get);
    ADD_METHOD_VIA_REGEX(Alloys::show, "/alloys-raw/([a-z]+)", drogon::Get);
    METHOD_LIST_END

    using Callback = std::function<void(const drogon::HttpResponsePtr &)>;
    void list(const drogon::HttpRequestPtr &req, Callback &&callback) const;
    void create(const drogon::HttpRequestPtr &req, Callback &&callback) const;
    void show(const drogon::HttpRequestPtr &req, Callback &&callback, std::string id) const;
    void tests(const drogon::HttpRequestPtr &req, Callback &&callback, std::string id, int testNo, std::string unit) const;
};
}  // namespace api::v1
