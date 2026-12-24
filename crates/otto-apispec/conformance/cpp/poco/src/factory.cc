#include "factory.h"

#include <Poco/Net/HTTPServerRequest.h>
#include <Poco/URI.h>

#include <cstdlib>

#include "handlers.h"

using Poco::Net::HTTPRequest;
using Poco::Net::HTTPRequestHandler;
using Poco::Net::HTTPServerRequest;

HTTPRequestHandler *Factory::createRequestHandler(const HTTPServerRequest &request)
{
    const std::string &method = request.getMethod();
    const std::string path = Poco::URI(request.getURI()).getPath();

    if (path == "/" && method == HTTPRequest::HTTP_GET)
        return new HomeHandler;

    if (path == "/status" && (method == HTTPRequest::HTTP_GET || method == HTTPRequest::HTTP_HEAD))
        return new DoneHandler;

    if (path == "/staff/rota" && method == "GET")
        return new RotaHandler;

    if (path == "/api/v1/tins")
    {
        if (method == HTTPRequest::HTTP_GET)
            return new ListTinsHandler;
        if (method == HTTPRequest::HTTP_POST)
            return new AddTinHandler;
    }

    if (path.rfind("/api/v1/tins/", 0) == 0)
    {
        const std::string id = path.substr(13);
        if (method == HTTPRequest::HTTP_GET)
            return new ShowTinHandler(id);
        if (method == HTTPRequest::HTTP_PUT)
            return new ReplaceTinHandler(id);
        if (method == HTTPRequest::HTTP_DELETE)
            return new DoneHandler;
    }

    if (path == std::getenv("APP_HOOK_PATH") && method == HTTPRequest::HTTP_POST)
        return new DoneHandler;

    return new MissingHandler;
}
