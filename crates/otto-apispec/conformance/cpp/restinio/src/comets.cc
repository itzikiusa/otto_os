#include "comets.hpp"

void add_comets(router_t &router)
{
    const auto handler = std::make_shared<comets_handler_t>();
    const auto by = [&](auto method) {
        using namespace std::placeholders;
        return std::bind(method, handler, _1, _2);
    };

    router.http_get("/api/v1/comets", by(&comets_handler_t::on_list));
    router.http_post("/api/v1/comets", by(&comets_handler_t::on_create));
    router.http_get("/api/v1/comets/:id(\\d+)", by(&comets_handler_t::on_show));
    router.http_put("/api/v1/comets/:id(\\d+)", by(&comets_handler_t::on_replace));
    router.http_delete("/api/v1/comets/:id(\\d+)", by(&comets_handler_t::on_remove));
    router.add_handler(restinio::http_method_patch(), R"(/api/v1/comets/:id(\d+)/name)", by(&comets_handler_t::on_rename));
}
