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
# ENGINE_SHARED=ON builds libllama, libmtmd and ggml as shared libraries (a distribution package
# installs them beside the engine, which finds them by its rpath); with ENGINE_BACKEND_DL=ON
# (needs ENGINE_SHARED) the CPU backend is built once per instruction set (GGML_CPU_ALL_VARIANTS)
# as libggml-cpu-*.so beside the engine and the engine loads the best one for the processor it
# runs on at start. Default: static libraries in one program.
option(ENGINE_SHARED "build the libraries shared" OFF)
option(ENGINE_BACKEND_DL "one CPU backend per instruction set, picked at run time (needs ENGINE_SHARED)" OFF)
if(ENGINE_BACKEND_DL AND NOT ENGINE_SHARED)
  message(FATAL_ERROR "ENGINE_BACKEND_DL needs ENGINE_SHARED")
endif()
if(ENGINE_SHARED)
  set(BUILD_SHARED_LIBS ON CACHE BOOL "" FORCE)
else()
  set(BUILD_SHARED_LIBS OFF CACHE BOOL "" FORCE)
endif()
if(ENGINE_SHARED)
  # the libraries are installed beside the engine: every program and library finds the others there
  set(CMAKE_BUILD_WITH_INSTALL_RPATH ON)
  set(CMAKE_INSTALL_RPATH "$ORIGIN")
endif()
if(ENGINE_BACKEND_DL)
  set(GGML_BACKEND_DL ON CACHE BOOL "" FORCE)
  set(GGML_CPU_ALL_VARIANTS ON CACHE BOOL "" FORCE)
  set(GGML_NATIVE OFF CACHE BOOL "" FORCE)
endif()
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
if(ENGINE_BACKEND_DL)
  target_compile_definitions(glassine-assistant-engine PRIVATE ENGINE_BACKEND_DL=1)
endif()
if(ENGINE_STATIC)
  target_link_options(glassine-assistant-engine PRIVATE -static -s)
endif()
