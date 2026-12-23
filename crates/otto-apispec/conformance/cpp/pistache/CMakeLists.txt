cmake_minimum_required(VERSION 3.16)
project(skatepark CXX)

set(CMAKE_CXX_STANDARD 20)
set(CMAKE_CXX_STANDARD_REQUIRED ON)

find_package(PkgConfig REQUIRED)
find_package(nlohmann_json REQUIRED)
set(ENV{PKG_CONFIG_PATH} "${CMAKE_PREFIX_PATH}/lib/pkgconfig:$ENV{PKG_CONFIG_PATH}")
pkg_check_modules(PISTACHE REQUIRED IMPORTED_TARGET libpistache)
include_directories(${CMAKE_PREFIX_PATH}/include)

file(GLOB SOURCES CONFIGURE_DEPENDS src/*.cc)
list(FILTER SOURCES EXCLUDE REGEX "main\\.cc$")
add_executable(skatepark src/main.cc ${SOURCES})
target_link_libraries(skatepark PRIVATE PkgConfig::PISTACHE nlohmann_json::nlohmann_json)
