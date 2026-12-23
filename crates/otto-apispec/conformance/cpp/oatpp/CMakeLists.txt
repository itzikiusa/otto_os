cmake_minimum_required(VERSION 3.16)
project(windmill CXX)

set(CMAKE_CXX_STANDARD 17)
set(CMAKE_CXX_STANDARD_REQUIRED ON)

find_package(oatpp 1.3.0 REQUIRED)
find_package(oatpp-swagger 1.3.0 REQUIRED)
add_compile_definitions(OATPP_SWAGGER_RES_PATH="${OATPP_BASE_DIR}/bin/oatpp-swagger/res")

file(GLOB SOURCES CONFIGURE_DEPENDS src/*.cc)
list(FILTER SOURCES EXCLUDE REGEX "main\\.cc$")
add_executable(windmill src/main.cc ${SOURCES})
target_link_libraries(windmill PRIVATE oatpp::oatpp oatpp::oatpp-swagger)

option(TRUTH "Build the route lister" OFF)
if(TRUTH)
  add_executable(truth truth/truth.cc ${SOURCES})
  target_include_directories(truth PRIVATE src)
  target_link_libraries(truth PRIVATE oatpp::oatpp oatpp::oatpp-swagger)
endif()
