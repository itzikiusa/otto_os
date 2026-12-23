cmake_minimum_required(VERSION 3.16)
project(stampclub CXX)

set(CMAKE_CXX_STANDARD 17)
set(CMAKE_CXX_STANDARD_REQUIRED ON)

find_package(OpenSSL REQUIRED)
find_package(cpprestsdk REQUIRED)

file(GLOB SOURCES CONFIGURE_DEPENDS src/*.cc)
list(FILTER SOURCES EXCLUDE REGEX "main\\.cc$")
add_executable(stampclub src/main.cc ${SOURCES})
target_link_libraries(stampclub PRIVATE cpprestsdk::cpprest OpenSSL::SSL)
