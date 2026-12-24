cmake_minimum_required(VERSION 3.16)
project(observatory CXX)

set(CMAKE_CXX_STANDARD 20)
set(CMAKE_CXX_STANDARD_REQUIRED ON)

find_package(nlohmann_json REQUIRED)
find_package(llhttp REQUIRED)
find_package(Threads REQUIRED)
add_compile_definitions(ASIO_STANDALONE FMT_HEADER_ONLY)
include_directories(${CMAKE_PREFIX_PATH}/include)

file(GLOB SOURCES CONFIGURE_DEPENDS src/*.cc)
list(FILTER SOURCES EXCLUDE REGEX "main\\.cc$")
add_executable(observatory src/main.cc ${SOURCES})
target_link_libraries(observatory PRIVATE nlohmann_json::nlohmann_json llhttp::llhttp_static Threads::Threads)
