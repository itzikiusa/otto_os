#pragma once

#include <userver/server/handlers/auth/auth_checker_factory.hpp>

namespace kiteschool {

class BearerFactory final : public userver::server::handlers::auth::AuthCheckerFactoryBase {
public:
    static constexpr std::string_view kAuthType = "bearer";

    explicit BearerFactory(const userver::components::ComponentContext&) {}

    userver::server::handlers::auth::AuthCheckerBasePtr MakeAuthChecker(
        const userver::server::handlers::auth::HandlerAuthConfig& config
    ) const override;
};

}  // namespace kiteschool
