#include "pots.hh"

using namespace li;

static auto new_pot()
{
    return mmm(s::id = int(), s::name = std::string(), s::glaze_no = int(),
               s::handles = std::vector<decltype(mmm(s::colour = std::string(), s::length = double()))>());
}

static auto sample(int id)
{
    auto pot = new_pot();
    pot.id = id;
    pot.name = "Bo";
    pot.glaze_no = 2;
    pot.handles.push_back(mmm(s::colour = std::string("x"), s::length = 2.5));
    return pot;
}

http_api make_pots()
{
    http_api api;

    api.get("/api/pots") = [](http_request &request, http_response &response) {
        auto query = request.get_parameters(s::page = int(), s::maker = std::optional<std::string>());
        response.set_header("X-Trace", request.header("X-Trace-Id"));
        response.write_json(std::vector<decltype(new_pot())>{sample(query.page)});
    };

    api.post("/api/pots/new") = [](http_request &request, http_response &response) {
        auto pot = new_pot();
        request.post_parameters(pot);
        response.set_status(201);
        response.write_json(pot);
    };

    api.get("/api/pots/{{id}}") = [](http_request &request, http_response &response) {
        auto params = request.url_parameters(s::id = int());
        if (params.id == 0)
            throw http_error::not_found("no such pot");
        response.write_json(sample(params.id));
    };

    api.put("/api/pots/{{id}}/glaze") = [](http_request &request, http_response &response) {
        auto params = request.url_parameters(s::id = int());
        auto body = request.post_parameters(s::glaze_no = int());
        response.write_json(s::id = params.id, s::glaze_no = body.glaze_no);
    };

    // Registered with the number of the method.
    api(http_api::POST, "/api/search") = [](http_request &request, http_response &response) {
        auto form = request.post_parameters(s::name = std::string(), s::page = int());
        response.write_json(s::name = form.name, s::page = form.page);
    };
    return api;
}
