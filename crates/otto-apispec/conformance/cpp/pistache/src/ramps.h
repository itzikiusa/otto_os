#pragma once
#include <nlohmann/json.hpp>
#include <pistache/router.h>

#include <string>
#include <vector>

struct Rail
{
    std::string colour;
    double length;
    NLOHMANN_DEFINE_TYPE_INTRUSIVE(Rail, colour, length)
};

struct Ramp
{
    int id;
    std::string name;
    int spot_no;
    std::vector<Rail> rails;
    std::string note;
    NLOHMANN_DEFINE_TYPE_INTRUSIVE(Ramp, id, name, spot_no, rails, note)
};

class RampController
{
public:
    void setupRoutes(Pistache::Rest::Router &router);

private:
    void list(const Pistache::Rest::Request &request, Pistache::Http::ResponseWriter response);
    void create(const Pistache::Rest::Request &request, Pistache::Http::ResponseWriter response);
    void show(const Pistache::Rest::Request &request, Pistache::Http::ResponseWriter response);
    void replace(const Pistache::Rest::Request &request, Pistache::Http::ResponseWriter response);
    void rename(const Pistache::Rest::Request &request, Pistache::Http::ResponseWriter response);
    void remove(const Pistache::Rest::Request &request, Pistache::Http::ResponseWriter response);
};
