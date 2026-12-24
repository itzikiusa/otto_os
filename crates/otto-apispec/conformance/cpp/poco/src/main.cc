#include <Poco/Net/HTTPServer.h>
#include <Poco/Net/ServerSocket.h>
#include <Poco/Util/ServerApplication.h>

#include <cstdlib>

#include "factory.h"

class Cannery : public Poco::Util::ServerApplication
{
    int main(const std::vector<std::string> &) override
    {
        const char *port = std::getenv("PORT");
        Poco::Net::ServerSocket socket(Poco::Net::SocketAddress("127.0.0.1", port ? std::atoi(port) : 8080));
        Poco::Net::HTTPServer server(new Factory, socket, new Poco::Net::HTTPServerParams);
        server.start();
        waitForTerminationRequest();
        server.stop();
        return EXIT_OK;
    }
};

POCO_SERVER_MAIN(Cannery)
