#include "TokenFilter.h"

using namespace drogon;

void TokenFilter::doFilter(const HttpRequestPtr &req, FilterCallback &&stop, FilterChainCallback &&next)
{
    if (req->getHeader("Authorization") == "Bearer letmein")
    {
        next();
        return;
    }
    auto resp = HttpResponse::newHttpResponse();
    resp->setStatusCode(k401Unauthorized);
    resp->addHeader("WWW-Authenticate", "Bearer");
    stop(resp);
}
