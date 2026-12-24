#pragma once

#include <drogon/HttpSimpleController.h>

class StatusController : public drogon::HttpSimpleController<StatusController>
{
  public:
    void asyncHandleHttpRequest(const drogon::HttpRequestPtr &req, std::function<void(const drogon::HttpResponsePtr &)> &&callback) override;
    PATH_LIST_BEGIN
    PATH_ADD("/status", drogon::Get);
    PATH_ADD("/status/full", drogon::Get, drogon::Post, "TokenFilter");
    PATH_ADD("/any-status");
    PATH_LIST_END
};
