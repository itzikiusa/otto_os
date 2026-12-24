#pragma once

#include <crow.h>

/// Only for routes that name it.
struct Login : crow::ILocalMiddleware
{
    struct context
    {
    };

    void before_handle(crow::request &req, crow::response &res, context &)
    {
        if (req.get_header_value("Authorization") != "Bearer letmein")
        {
            res.code = 401;
            res.set_header("WWW-Authenticate", "Bearer");
            res.end();
        }
    }

    void after_handle(crow::request &, crow::response &, context &) {}
};

using App = crow::App<Login>;

void addRoutes(App &app);
void addTrees(crow::Blueprint &trees);
