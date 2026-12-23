#pragma once

#include <string>

namespace paths
{
inline constexpr char kHealth[] = "/healthz";
inline const std::string kApi = "/api/v1";
}  // namespace paths

void registerRoutes();
