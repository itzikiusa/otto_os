#include <string>
#include <vector>

#include "app.h"

namespace
{
struct Apple
{
    std::string kind;
    double grams;
};

struct Tree
{
    int id;
    std::string name;
    int row_no;
    std::vector<Apple> apples;
    std::string note;
};

crow::json::wvalue toJson(const Tree &tree)
{
    crow::json::wvalue body;
    body["id"] = tree.id;
    body["name"] = tree.name;
    body["row_no"] = tree.row_no;
    for (size_t i = 0; i < tree.apples.size(); ++i)
    {
        body["apples"][i]["kind"] = tree.apples[i].kind;
        body["apples"][i]["grams"] = tree.apples[i].grams;
    }
    body["note"] = tree.note;
    return body;
}

Tree fromJson(const crow::json::rvalue &body)
{
    Tree tree;
    tree.id = body["id"].i();
    tree.name = body["name"].s();
    tree.row_no = body["row_no"].i();
    for (const auto &apple : body["apples"])
    {
        tree.apples.push_back({apple["kind"].s(), apple["grams"].d()});
    }
    tree.note = body["note"].s();
    return tree;
}

Tree sample(int id, const std::string &name)
{
    return {id, name, 2, {{"russet", 120.5}}, "old"};
}
}  // namespace

void addTrees(crow::Blueprint &trees)
{
    CROW_BP_ROUTE(trees, "")
    ([](const crow::request &req) {
        const char *page = req.url_params.get("page");
        const char *name = req.url_params.get("name");
        std::vector<crow::json::wvalue> all;
        all.push_back(toJson(sample(page ? std::stoi(page) : 1, (name ? name : "any") + req.get_header_value("X-Trace-Id"))));
        return crow::json::wvalue(all);
    });

    CROW_BP_ROUTE(trees, "").methods("POST"_method)([](const crow::request &req) {
        auto body = crow::json::load(req.body);
        if (!body)
        {
            return crow::response(400);
        }
        return crow::response(201, toJson(fromJson(body)));
    });

    CROW_BP_ROUTE(trees, "/<int>")
    ([](int id) {
        if (id == 0)
        {
            return crow::response(crow::status::NOT_FOUND);
        }
        return crow::response(toJson(sample(id, "pippin")));
    });

    CROW_BP_ROUTE(trees, "/<int>").methods("PUT"_method, "DELETE"_method)([](const crow::request &req, int) {
        if (req.method == "DELETE"_method)
        {
            return crow::response(204);
        }
        auto body = crow::json::load(req.body);
        return body ? crow::response(toJson(fromJson(body))) : crow::response(400);
    });

    CROW_BP_ROUTE(trees, "/<int>/name").methods("PATCH"_method)([](const crow::request &req, int) {
        const char *name = req.get_body_params().get("name");
        crow::json::wvalue body;
        body["name"] = name ? name : "";
        return crow::response(body);
    });

    CROW_BP_ROUTE(trees, "/<int>/photo").methods("POST"_method)([](const crow::request &req, int) {
        if (req.get_header_value("Content-Type").rfind("multipart/form-data", 0) != 0)
        {
            return crow::response(400);
        }
        crow::multipart::message form(req);
        crow::json::wvalue body;
        body["size"] = form.get_part_by_name("photo").body.size();
        return crow::response(body);
    });
}
