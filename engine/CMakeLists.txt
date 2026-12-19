# SPDX-License-Identifier: GPL-2.0-or-later
# glassine-assistant-engine: the model engine behind docs/engine.md, on llama.cpp (libllama,
# libmtmd, the chat templates of libcommon). The fork is the submodule llama.cpp.
cmake_minimum_required(VERSION 3.20)
project(glassine-assistant-engine LANGUAGES C CXX)

set(CMAKE_CXX_STANDARD 17)
set(CMAKE_CXX_STANDARD_REQUIRED ON)
if(NOT CMAKE_BUILD_TYPE)
  set(CMAKE_BUILD_TYPE Release)
endif()

# the engine never uses the network, no server, no tools, no UI
set(BUILD_SHARED_LIBS OFF CACHE BOOL "" FORCE)
set(LLAMA_BUILD_COMMON ON CACHE BOOL "" FORCE)
set(LLAMA_BUILD_TOOLS OFF CACHE BOOL "" FORCE)
set(LLAMA_BUILD_MTMD ON CACHE BOOL "" FORCE)
set(LLAMA_BUILD_TESTS OFF CACHE BOOL "" FORCE)
set(LLAMA_BUILD_EXAMPLES OFF CACHE BOOL "" FORCE)
set(LLAMA_BUILD_SERVER OFF CACHE BOOL "" FORCE)
set(LLAMA_BUILD_APP OFF CACHE BOOL "" FORCE)
set(LLAMA_BUILD_UI OFF CACHE BOOL "" FORCE)
set(LLAMA_CURL OFF CACHE BOOL "" FORCE)
set(LLAMA_OPENSSL OFF CACHE BOOL "" FORCE)
set(LLAMA_SUBPROCESS OFF CACHE BOOL "" FORCE)
set(MTMD_VIDEO OFF CACHE BOOL "" FORCE)
set(GGML_OPENMP OFF CACHE BOOL "" FORCE)

find_package(Threads REQUIRED)
add_subdirectory(llama.cpp EXCLUDE_FROM_ALL)

add_executable(glassine-assistant-engine
  src/main.cpp
  src/engine.cpp
  src/manifest.cpp
  src/base64.cpp
  src/audio.cpp)
target_include_directories(glassine-assistant-engine PRIVATE src
  llama.cpp/vendor llama.cpp/common llama.cpp/include llama.cpp/tools/mtmd)
target_link_libraries(glassine-assistant-engine PRIVATE llama-common mtmd llama Threads::Threads)
if(ENGINE_STATIC)
  target_link_options(glassine-assistant-engine PRIVATE -static -s)
endif()
