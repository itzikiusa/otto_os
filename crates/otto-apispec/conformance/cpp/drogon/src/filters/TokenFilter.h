#pragma once

#include <drogon/HttpFilter.h>

class TokenFilter : public drogon::HttpFilter<TokenFilter>
{
  public:
    void doFilter(const drogon::HttpRequestPtr &req, drogon::FilterCallback &&stop, drogon::FilterChainCallback &&next) override;
};
