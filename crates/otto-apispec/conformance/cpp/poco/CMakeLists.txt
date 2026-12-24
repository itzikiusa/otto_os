cmake_minimum_required(VERSION 3.16)
project(cannery CXX)

set(CMAKE_CXX_STANDARD 20)
set(CMAKE_CXX_STANDARD_REQUIRED ON)

find_package(Poco REQUIRED COMPONENTS Foundation Net JSON Util)

file(GLOB SOURCES CONFIGURE_DEPENDS src/*.cc)
list(FILTER SOURCES EXCLUDE REGEX "main\\.cc$")
add_executable(cannery src/main.cc ${SOURCES})
target_link_libraries(cannery PRIVATE Poco::Util Poco::Net Poco::JSON Poco::Foundation)
