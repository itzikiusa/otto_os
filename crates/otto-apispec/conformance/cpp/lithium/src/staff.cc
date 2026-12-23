#include "staff.hh"

using namespace li;

static void check_login(http_request &request)
{
    if (request.header("Authorization") != "Bearer letmein")
        throw http_error::unauthorized("log in first");
}

http_api make_staff()
{
    http_api api;
    api.get("/rota") = [](http_request &request, http_response &response) {
        check_login(request);
        response.write_json(s::name = std::string("Bo"), s::shift = 1);
    };
    api.post("/people/{{name}}") = [](http_request &request, http_response &response) {
        check_login(request);
        auto params = request.url_parameters(s::name = std::string());
        response.write("hired ", params.name);
    };
    return api;
}
