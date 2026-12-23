#include <userver/components/fs_cache.hpp>
#include <userver/components/minimal_server_component_list.hpp>
#include <userver/server/handlers/auth/auth_checker_factory.hpp>
#include <userver/server/handlers/http_handler_static.hpp>
#include <userver/server/handlers/implicit_options.hpp>
#include <userver/server/handlers/ping.hpp>
#include <userver/utils/daemon_run.hpp>

#include "auth.hpp"
#include "kites.hpp"
#include "pages.hpp"

int main(int argc, char* argv[]) {
    userver::server::handlers::auth::RegisterAuthCheckerFactory<kiteschool::BearerFactory>();

    const auto component_list = userver::components::MinimalServerComponentList()
                                    .Append<userver::components::FsCache>("fs-cache-main")
                                    .Append<userver::server::handlers::HttpHandlerStatic>()
                                    .Append<userver::server::handlers::Ping>()
                                    .Append<userver::server::handlers::ImplicitOptions>()
                                    .Append<kiteschool::Kites>()
                                    .Append<kiteschool::OneKite>()
                                    .Append<kiteschool::KiteName>()
                                    .Append<kiteschool::KitePhoto>()
                                    .Append<kiteschool::Winds>()
                                    .Append<kiteschool::Files>()
                                    .Append<kiteschool::Live>()
                                    .Append<kiteschool::Empty>("handler-rota")
                                    .Append<kiteschool::Empty>("handler-dismiss")
                                    .Append<kiteschool::Empty>("handler-feed")
                                    .Append<kiteschool::Empty>("handler-side-east")
                                    .Append<kiteschool::Empty>("handler-side-west")
                                    .Append<kiteschool::Empty>("handler-hook")
                                    .Append<kiteschool::Empty>("handler-old");
    return userver::utils::DaemonMain(argc, argv, component_list);
}
