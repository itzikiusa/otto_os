#include "handlers.h"

#include <Poco/Exception.h>
#include <Poco/JSON/Object.h>
#include <Poco/JSON/Parser.h>
#include <Poco/Net/HTMLForm.h>
#include <Poco/Net/HTTPServerRequest.h>
#include <Poco/Net/HTTPServerResponse.h>

using Poco::JSON::Array;
using Poco::JSON::Object;
using Poco::Net::HTTPResponse;
using Poco::Net::HTTPServerRequest;
using Poco::Net::HTTPServerResponse;

namespace
{
void sendJson(HTTPServerResponse &response, const Poco::Dynamic::Var &body, HTTPResponse::HTTPStatus status = HTTPResponse::HTTP_OK)
{
    response.setStatusAndReason(status);
    response.setContentType("application/json");
    Poco::JSON::Stringifier::stringify(body, response.send());
}

Object::Ptr sample(int id, const std::string &name)
{
    Object::Ptr label = new Object;
    label->set("text", "sardines");
    label->set("grams", 125.5);
    Array::Ptr labels = new Array;
    labels->add(label);
    Object::Ptr tin = new Object;
    tin->set("id", id);
    tin->set("name", name);
    tin->set("lot_no", 2);
    tin->set("labels", labels);
    tin->set("note", "oily");
    return tin;
}

/// Reads the body and answers with the fields that a tin has.
void store(HTTPServerRequest &request, HTTPServerResponse &response, HTTPResponse::HTTPStatus status)
{
    try
    {
        Object::Ptr body = Poco::JSON::Parser().parse(request.stream()).extract<Object::Ptr>();
        Object::Ptr tin = new Object;
        tin->set("id", body->getValue<int>("id"));
        tin->set("name", body->getValue<std::string>("name"));
        tin->set("lot_no", body->getValue<int>("lot_no"));
        tin->set("labels", body->getArray("labels"));
        tin->set("note", body->optValue<std::string>("note", ""));
        sendJson(response, tin, status);
    }
    catch (const Poco::Exception &)
    {
        response.setStatusAndReason(HTTPResponse::HTTP_BAD_REQUEST);
        response.send();
    }
}
}  // namespace

void HomeHandler::handleRequest(HTTPServerRequest &, HTTPServerResponse &response)
{
    response.setContentType("text/plain");
    response.send() << "cannery";
}

void DoneHandler::handleRequest(HTTPServerRequest &, HTTPServerResponse &response)
{
    response.setStatusAndReason(HTTPResponse::HTTP_NO_CONTENT);
    response.send();
}

void MissingHandler::handleRequest(HTTPServerRequest &, HTTPServerResponse &response)
{
    response.setStatusAndReason(HTTPResponse::HTTP_NOT_FOUND);
    response.send();
}

void RotaHandler::handleRequest(HTTPServerRequest &request, HTTPServerResponse &response)
{
    if (request.get("Authorization", "") != "Bearer letmein")
    {
        response.set("WWW-Authenticate", "Bearer");
        response.setStatusAndReason(HTTPResponse::HTTP_UNAUTHORIZED);
        response.send();
        return;
    }
    Array::Ptr people = new Array;
    people->add("Ann");
    sendJson(response, people);
}

void ListTinsHandler::handleRequest(HTTPServerRequest &request, HTTPServerResponse &response)
{
    Poco::Net::HTMLForm query(request);
    const int page = std::stoi(query.get("page", "1"));
    Array::Ptr tins = new Array;
    tins->add(sample(page, query.get("name", "any") + request.get("X-Trace-Id", "")));
    sendJson(response, tins);
}

void AddTinHandler::handleRequest(HTTPServerRequest &request, HTTPServerResponse &response)
{
    store(request, response, HTTPResponse::HTTP_CREATED);
}

void ShowTinHandler::handleRequest(HTTPServerRequest &, HTTPServerResponse &response)
{
    if (_id == "0")
    {
        response.setStatusAndReason(HTTPResponse::HTTP_NOT_FOUND);
        response.send();
        return;
    }
    sendJson(response, sample(std::stoi(_id), "sprats"));
}

void ReplaceTinHandler::handleRequest(HTTPServerRequest &request, HTTPServerResponse &response)
{
    store(request, response, HTTPResponse::HTTP_OK);
}
