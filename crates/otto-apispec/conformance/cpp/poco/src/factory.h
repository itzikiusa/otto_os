#pragma once

#include <Poco/Net/HTTPRequestHandlerFactory.h>

/// POCO has no router: the factory picks the handler from the method and the address.
class Factory : public Poco::Net::HTTPRequestHandlerFactory
{
public:
    Poco::Net::HTTPRequestHandler *createRequestHandler(const Poco::Net::HTTPServerRequest &request) override;
};
