#include <cstdlib>

#include "pages.hpp"
#include "server.hpp"
#include "telescopes.hpp"

template <typename Router>
auto shared(std::unique_ptr<Router> router)
{
    return [router = std::shared_ptr<Router>(std::move(router))](const restinio::request_handle_t &req) { return (*router)(req); };
}

int main()
{
    const auto port = static_cast<std::uint16_t>(std::atoi(std::getenv("PORT")));
    restinio::run(restinio::on_this_thread<traits_t>()
                      .port(port)
                      .address("127.0.0.1")
                      .request_handler(shared(make_pages()), shared(make_telescopes())));
}
