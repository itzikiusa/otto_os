cmake_minimum_required(VERSION 3.16)
project(orchard CXX)

set(CMAKE_CXX_STANDARD 20)
set(CMAKE_CXX_STANDARD_REQUIRED ON)

find_package(Crow CONFIG REQUIRED)

file(GLOB SOURCES CONFIGURE_DEPENDS src/*.cc)
list(FILTER SOURCES EXCLUDE REGEX "main\\.cc$")
add_executable(orchard src/main.cc ${SOURCES})
target_link_libraries(orchard PRIVATE Crow::Crow)
