#pragma once
#include <pistache/description.h>
#include <pistache/endpoint.h>
#include <pistache/router.h>

#include <memory>

#include "ramps.h"

class Park
{
public:
    explicit Park(Pistache::Address address);
    void init(size_t threads);
    void start();

private:
    void setupRoutes();
    void describe();

    void score(const Pistache::Rest::Request &request, Pistache::Http::ResponseWriter response);
    void rota(const Pistache::Rest::Request &request, Pistache::Http::ResponseWriter response);
    void dismiss(const Pistache::Rest::Request &request, Pistache::Http::ResponseWriter response);
    void boards(const Pistache::Rest::Request &request, Pistache::Http::ResponseWriter response);
    void addBoard(const Pistache::Rest::Request &request, Pistache::Http::ResponseWriter response);

    std::shared_ptr<Pistache::Http::Endpoint> endpoint;
    Pistache::Rest::Description shop;
    Pistache::Rest::Router router;
    RampController ramps;
};
