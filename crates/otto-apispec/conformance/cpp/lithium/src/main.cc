#include <cstdlib>
#include <string>

#include "pots.hh"
#include "staff.hh"

using namespace li;

int main()
{
    http_api api = make_pots();

    api.get("/") = [](http_request &, http_response &response) { response.write("pottery"); };
    api(http_api::ANY, "/ping") = [](http_request &, http_response &response) { response.write("pong"); };
    api.get("/files/{{path...}}") = [](http_request &request, http_response &response) {
        response.write(request.url_parameters(s::path = std::string()).path);
    };
    api.get("/kilns/{{from}}/to/{{to}}") = [](http_request &request, http_response &response) {
        auto way = request.url_parameters(s::from = std::string(), s::to = int());
        response.write_json(s::from = way.from, s::to = way.to);
    };
    api.get("/old") = [](http_request &, http_response &response) {
        response.set_header("Location", "/");
        response.set_status(302);
    };

    for (const char *side : {"east", "west"})
        api.get(std::string("/sides/") + side) = [side](http_request &, http_response &response) { response.write(std::string(side)); };

    api.post(std::getenv("APP_HOOK_PATH")) = [](http_request &, http_response &response) { response.set_status(204); };

    api.add_subapi("/staff", make_staff());
    api.add_subapi("/assets", serve_directory(std::getenv("ASSETS")));

    http_serve(api, std::atoi(std::getenv("PORT")), s::nthreads = 2);
}
