#include "auth.hpp"

#include <userver/http/common_headers.hpp>

namespace kiteschool {

namespace auth = userver::server::handlers::auth;

namespace {

class BearerChecker final : public auth::AuthCheckerBase {
public:
    auth::AuthCheckResult CheckAuth(
        const userver::server::http::HttpRequest& request,
        userver::server::request::RequestContext&
    ) const override {
        if (request.GetHeader(userver::http::headers::kAuthorization) == "Bearer letmein") return {};
        return auth::AuthCheckResult{
            auth::AuthCheckResult::Status::kTokenNotFound,
            {},
            "log in first",
            userver::server::handlers::HandlerErrorCode::kUnauthorized
        };
    }

    bool SupportsUserAuth() const noexcept override { return true; }
};

}  // namespace

auth::AuthCheckerBasePtr BearerFactory::MakeAuthChecker(const auth::HandlerAuthConfig&) const {
    return std::make_shared<BearerChecker>();
}

}  // namespace kiteschool
