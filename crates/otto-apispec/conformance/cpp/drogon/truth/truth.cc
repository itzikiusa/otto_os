#include <drogon/drogon.h>

#include <cstdlib>
#include <fstream>

#include "routes.h"

int main()
{
    registerRoutes();
    auto &app = drogon::app();
    app.registerBeginningAdvice([&app] {
        std::ofstream out("routes.tsv");
        for (const auto &[path, method, description] : app.getHandlersInfo())
        {
            const bool groups = path.find('(') != std::string::npos;
            out << drogon::to_string_view(method) << "\t" << path << "\t" << (groups ? "groups" : "") << "\n";
        }
    });
    app.setLogLevel(trantor::Logger::kError).addListener("127.0.0.1", std::atoi(std::getenv("PORT"))).run();
}
