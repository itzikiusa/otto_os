cmake_minimum_required(VERSION 3.16)
project(pottery CXX)

set(CMAKE_CXX_STANDARD 20)
set(CMAKE_CXX_STANDARD_REQUIRED ON)

find_package(OpenSSL REQUIRED)
find_library(BOOST_CONTEXT boost_context REQUIRED)
include_directories(${CMAKE_PREFIX_PATH}/include)

file(GLOB SOURCES CONFIGURE_DEPENDS src/*.cc)
list(FILTER SOURCES EXCLUDE REGEX "main\\.cc$")
add_executable(pottery src/main.cc ${SOURCES})
target_link_libraries(pottery PRIVATE ${BOOST_CONTEXT} OpenSSL::SSL OpenSSL::Crypto)
