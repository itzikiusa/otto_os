cmake_minimum_required(VERSION 3.21)
project(kiteschool CXX)

add_subdirectory(${USERVER_DIR} userver)
userver_setup_environment()

add_library(kiteschool_objs OBJECT
  src/auth.cpp
  src/kites.cpp
  src/pages.cpp
)
target_include_directories(kiteschool_objs PUBLIC src)
target_link_libraries(kiteschool_objs PUBLIC userver::core)

add_executable(kiteschool src/main.cpp)
target_link_libraries(kiteschool PRIVATE kiteschool_objs)
