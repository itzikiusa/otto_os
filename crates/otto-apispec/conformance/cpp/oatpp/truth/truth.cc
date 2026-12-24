// Writes every address that HttpRouter prints about itself; the document of oatpp-swagger adds the details.
#include <cstdlib>
#include <fstream>
#include <regex>

#include "app.h"

class Listing : public oatpp::base::Logger
{
public:
    void log(v_uint32, const std::string &tag, const std::string &message) override
    {
        static const std::regex line("url '(\\S+) (\\S+)' -> mapped");
        std::smatch found;
        if (tag != "Router" || !std::regex_search(message, found, line))
            return;
        const std::string path = found[2];
        const bool docs = path.rfind("/swagger", 0) == 0 || path.rfind("/api-docs", 0) == 0;
        out << found[1] << "\t" << path << "\t" << (docs ? "implicit" : "") << std::endl;
    }

    std::ofstream out{"routes.tsv"};
};

int main()
{
    oatpp::base::Environment::init();
    {
        App app;
        oatpp::base::Environment::setLogger(std::make_shared<Listing>());
        app.router->logRouterMappings();
        std::ofstream headers("headers.tsv");
        for (const auto &endpoint : app.endpoints.list)
        {
            const auto info = endpoint->info();
            for (const auto &name : info->headers.getOrder())
            {
                if (name != "Authorization")
                    headers << *info->method << "\t" << *info->path << "\t" << *name << "\t" << *info->headers[name].required << std::endl;
            }
        }
        headers.close();
        app.run(std::atoi(std::getenv("PORT")));
    }
    oatpp::base::Environment::destroy();
}
