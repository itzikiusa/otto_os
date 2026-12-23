cmake_minimum_required(VERSION 3.16)
project(foundry CXX)

set(CMAKE_CXX_STANDARD 20)
set(CMAKE_CXX_STANDARD_REQUIRED ON)

find_package(Drogon CONFIG REQUIRED)

file(GLOB SOURCES CONFIGURE_DEPENDS src/*.cc src/controllers/*.cc src/filters/*.cc)
add_executable(foundry src/main/main.cc ${SOURCES})
target_include_directories(foundry PRIVATE src)
target_link_libraries(foundry PRIVATE Drogon::Drogon)

option(TRUTH "Build the route lister" OFF)
if(TRUTH)
  add_executable(truth truth/truth.cc ${SOURCES})
  target_include_directories(truth PRIVATE src)
  target_link_libraries(truth PRIVATE Drogon::Drogon)
endif()
