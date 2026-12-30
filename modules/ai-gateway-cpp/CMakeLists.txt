cmake_minimum_required(VERSION 3.20)
project(ai_gateway_cpp LANGUAGES C CXX)

set(SPACETIMEDB_CPP_DIR "${CMAKE_CURRENT_SOURCE_DIR}/../../crates/bindings-cpp" CACHE PATH "" FORCE)
include(../../templates/basic-cpp/spacetimedb/CMakeLists.txt)
