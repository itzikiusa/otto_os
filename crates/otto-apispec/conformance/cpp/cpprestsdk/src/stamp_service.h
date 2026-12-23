#pragma once
#include <cpprest/http_listener.h>
#include <cpprest/json.h>

/// Answers for one stamp and for the whole collection.
class StampService
{
public:
    explicit StampService(const utility::string_t &base);

    pplx::task<void> open() { return listener.open(); }
    pplx::task<void> close() { return listener.close(); }

private:
    void handleGet(web::http::http_request request);
    void handlePost(web::http::http_request request);
    void handlePut(web::http::http_request request);
    void handleDelete(web::http::http_request request);

    web::http::experimental::listener::http_listener listener;
};
