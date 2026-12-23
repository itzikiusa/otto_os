#pragma once

#include <Poco/Net/HTTPRequestHandler.h>

#include <string>

#define HANDLER(Name)                                                                                        \
    class Name : public Poco::Net::HTTPRequestHandler                                                        \
    {                                                                                                        \
    public:                                                                                                  \
        void handleRequest(Poco::Net::HTTPServerRequest &, Poco::Net::HTTPServerResponse &) override;        \
    }

HANDLER(HomeHandler);
HANDLER(DoneHandler);
HANDLER(MissingHandler);
HANDLER(RotaHandler);
HANDLER(ListTinsHandler);
HANDLER(AddTinHandler);

class ShowTinHandler : public Poco::Net::HTTPRequestHandler
{
public:
    explicit ShowTinHandler(std::string id) : _id(std::move(id)) {}
    void handleRequest(Poco::Net::HTTPServerRequest &, Poco::Net::HTTPServerResponse &) override;

private:
    std::string _id;
};

class ReplaceTinHandler : public Poco::Net::HTTPRequestHandler
{
public:
    explicit ReplaceTinHandler(std::string id) : _id(std::move(id)) {}
    void handleRequest(Poco::Net::HTTPServerRequest &, Poco::Net::HTTPServerResponse &) override;

private:
    std::string _id;
};
