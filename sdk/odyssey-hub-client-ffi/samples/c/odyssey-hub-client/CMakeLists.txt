# Sample C client. Install the Odyssey SDK first (docs/sdk/install.md), then configure this
# with the vcpkg toolchain file, or with CMAKE_PREFIX_PATH set to where the SDK is installed.

cmake_minimum_required(VERSION 3.16)

# MSVC Hot Reload (Edit and Continue) where the policy exists.
if(POLICY CMP0141)
  cmake_policy(SET CMP0141 NEW)
  set(CMAKE_MSVC_DEBUG_INFORMATION_FORMAT "$<IF:$<AND:$<C_COMPILER_ID:MSVC>,$<CXX_COMPILER_ID:MSVC>>,$<$<CONFIG:Debug,RelWithDebInfo>:EditAndContinue>,$<$<CONFIG:Debug,RelWithDebInfo>:ProgramDatabase>>")
endif()

project(odyssey-hub-client LANGUAGES C CXX)

find_package(odyssey_hub_client CONFIG REQUIRED)

# `session` is for apps with a loop, such as games. `odyssey-hub-client` uses callbacks.
foreach(sample session odyssey-hub-client)
  add_executable(${sample} src/${sample}.c)
  set_target_properties(${sample} PROPERTIES C_STANDARD 11 C_STANDARD_REQUIRED ON)
  if(MSVC)
    # MSVC has <stdatomic.h> only behind this option.
    target_compile_options(${sample} PRIVATE /experimental:c11atomics)
  endif()
  target_link_libraries(${sample} PRIVATE ohc)
endforeach()

# Windows looks for the DLL beside the executable.
get_target_property(OHC_TYPE ohc TYPE)
if(WIN32 AND OHC_TYPE STREQUAL "SHARED_LIBRARY")
  add_custom_command(TARGET odyssey-hub-client POST_BUILD
    COMMAND ${CMAKE_COMMAND} -E copy_if_different "$<TARGET_FILE:ohc>" "$<TARGET_FILE_DIR:odyssey-hub-client>"
  )
endif()
