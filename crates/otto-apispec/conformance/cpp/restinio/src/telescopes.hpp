#pragma once
#include <restinio/core.hpp>
#include <restinio/router/easy_parser_router.hpp>

#include <memory>

std::unique_ptr<restinio::router::easy_parser_router_t> make_telescopes();
