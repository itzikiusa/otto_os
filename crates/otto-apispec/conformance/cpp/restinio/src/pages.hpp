#pragma once
#include <restinio/core.hpp>

#include <memory>

std::unique_ptr<restinio::router::express_router_t<>> make_pages();
