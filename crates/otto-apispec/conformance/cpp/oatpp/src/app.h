#pragma once

#include <oatpp/web/server/HttpRouter.hpp>
#include <oatpp/web/server/api/ApiController.hpp>

#include <memory>

/// Builds the router from the controllers.
class App
{
public:
    App();

    void run(int port);

    std::shared_ptr<oatpp::web::server::HttpRouter> router;
    oatpp::web::server::api::Endpoints endpoints;
};
