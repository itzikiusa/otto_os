#include <nlohmann/json.hpp>
#include <string>
#include <vector>

#include "routes.h"

using httplib::Request;
using httplib::Response;
using json = nlohmann::json;

struct Egg
{
    std::string colour;
    double grams;
};
NLOHMANN_DEFINE_TYPE_NON_INTRUSIVE(Egg, colour, grams)

struct Bird
{
    int id;
    std::string name;
    int ring_no;
    std::vector<Egg> eggs;
    std::string note;
};
NLOHMANN_DEFINE_TYPE_NON_INTRUSIVE(Bird, id, name, ring_no, eggs, note)

static Bird sample(int id, const std::string &name)
{
    return {id, name, 2, {{"blue", 7.5}}, "shy"};
}

static void answer(Response &res, const json &body, int status = 200)
{
    res.status = status;
    res.set_content(body.dump(), "application/json");
}

static void listBirds(const Request &req, Response &res)
{
    int page = req.has_param("page") ? std::stoi(req.get_param_value("page")) : 1;
    std::string name = req.get_param_value("name") + req.get_header_value("X-Trace-Id");
    answer(res, std::vector<Bird>{sample(page, name)});
}

static void addBird(const Request &req, Response &res)
{
    auto body = json::parse(req.body, nullptr, false);
    if (body.is_discarded())
    {
        res.status = 400;
        return;
    }
    answer(res, body.get<Bird>(), 201);
}

static void showBird(const Request &req, Response &res)
{
    int id = std::stoi(req.path_params.at("id"));
    if (id == 0)
    {
        return answer(res, {{"error", "no such bird"}}, 404);
    }
    answer(res, sample(id, "wren"));
}

void addBirds(httplib::Server &server, const std::string &prefix)
{
    server.Get(prefix, listBirds);
    server.Post(prefix, addBird);
    server.Get(prefix + "/:id", showBird);
    server.Put(prefix + "/:id", [](const Request &req, Response &res) { answer(res, json::parse(req.body).get<Bird>()); });
    server.Delete(prefix + "/:id", [](const Request &, Response &res) { res.status = 204; });
    server.Patch(prefix + "/:id/name", [](const Request &req, Response &res) { answer(res, {{"name", req.get_param_value("name")}}); });
    server.Post(prefix + "/:id/photo", [](const Request &req, Response &res) {
        if (!req.form.has_file("photo"))
        {
            res.status = 400;
            return;
        }
        answer(res, {{"size", req.form.get_file("photo").content.size()}});
    });
}
