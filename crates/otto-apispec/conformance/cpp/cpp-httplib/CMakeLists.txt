cmake_minimum_required(VERSION 3.16)
project(aviary CXX)

set(CMAKE_CXX_STANDARD 20)
set(CMAKE_CXX_STANDARD_REQUIRED ON)

find_package(httplib CONFIG REQUIRED)
find_package(nlohmann_json CONFIG REQUIRED)

file(GLOB SOURCES CONFIGURE_DEPENDS src/*.cc)
list(FILTER SOURCES EXCLUDE REGEX "main\\.cc$")
add_executable(aviary src/main.cc ${SOURCES})
target_link_libraries(aviary PRIVATE httplib::httplib nlohmann_json::nlohmann_json)
