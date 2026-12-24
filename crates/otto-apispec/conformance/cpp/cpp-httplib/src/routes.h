#pragma once

#include <httplib.h>

#include <string>

inline const std::string kApi = "/api/v1";

void addRoutes(httplib::Server &server);
void addBirds(httplib::Server &server, const std::string &prefix);
