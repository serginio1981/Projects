cmake_minimum_required(VERSION 3.16)
project(starkpel_pedal_node VERSION 0.1.0 LANGUAGES C)

# ---------------------------------------------------------------------------
# Options
# ---------------------------------------------------------------------------
option(PN_SANITIZE "Build everything with AddressSanitizer and UndefinedBehaviorSanitizer" OFF)
set(PN_CONTRACT_VECTORS_DIR "${CMAKE_CURRENT_SOURCE_DIR}/../../contracts/vectors"
    CACHE PATH "Directory with the shared test vectors (JSON) of the contracts")

if(NOT CMAKE_BUILD_TYPE AND NOT CMAKE_CONFIGURATION_TYPES)
  set(CMAKE_BUILD_TYPE RelWithDebInfo CACHE STRING "Build type" FORCE)
endif()

set(CMAKE_C_STANDARD 99)
set(CMAKE_C_STANDARD_REQUIRED ON)
set(CMAKE_C_EXTENSIONS OFF)

if(NOT CMAKE_C_COMPILER_ID MATCHES "GNU|Clang")
  message(FATAL_ERROR "pedal-node host build: only gcc and clang are supported "
                      "(found ${CMAKE_C_COMPILER_ID})")
endif()

add_compile_options(-Wall -Wextra -Werror -pedantic -Wconversion -Wshadow)

if(PN_SANITIZE)
  set(PN_SANITIZER_FLAGS -fsanitize=address,undefined -fno-sanitize-recover=all
                         -fno-omit-frame-pointer)
  # Refuse to continue without sanitizers when they were asked for: a build
  # that silently drops them would look like a sanitized run and not be one.
  include(CheckCSourceCompiles)
  set(CMAKE_REQUIRED_FLAGS "-fsanitize=address,undefined")
  set(CMAKE_REQUIRED_LINK_OPTIONS "-fsanitize=address,undefined")
  check_c_source_compiles("int main(void) { return 0; }" PN_SANITIZERS_LINK)
  unset(CMAKE_REQUIRED_FLAGS)
  unset(CMAKE_REQUIRED_LINK_OPTIONS)
  if(NOT PN_SANITIZERS_LINK)
    message(FATAL_ERROR
      "PN_SANITIZE=ON but ${CMAKE_C_COMPILER} cannot link a program with "
      "-fsanitize=address,undefined (is the sanitizer runtime of this compiler installed?).")
  endif()
  add_compile_options(${PN_SANITIZER_FLAGS})
  add_link_options(${PN_SANITIZER_FLAGS})
endif()

# ---------------------------------------------------------------------------
# Portable firmware core (what would be compiled for the microcontroller)
# ---------------------------------------------------------------------------
set(PN_CORE_SOURCES
  src/pn_crc16.c
  src/pn_cobs.c
  src/pn_protocol.c
  src/pn_debounce.c
  src/pn_node.c)
set(PN_CORE_HEADERS
  include/pn_crc16.h
  include/pn_cobs.h
  include/pn_protocol.h
  include/pn_debounce.h
  include/pn_node.h
  include/pn_hal.h)

add_library(pn_core STATIC ${PN_CORE_SOURCES})
target_include_directories(pn_core PUBLIC include)

# ---------------------------------------------------------------------------
# Host port: simulated HAL for tests, and the TCP simulator
# ---------------------------------------------------------------------------
# The core calls the HAL and the HAL only needs the headers of the core, so
# pn_hal_sim does not link pn_core: executables list "pn_core pn_hal_sim" in
# that order.
add_library(pn_hal_sim STATIC ports/host/pn_hal_sim.c)
target_include_directories(pn_hal_sim PUBLIC ports/host include)

if(UNIX)
  add_executable(pedal-node-sim ports/host/pedal_node_sim.c)
  target_link_libraries(pedal-node-sim PRIVATE pn_core)
else()
  message(WARNING "pedal-node-sim needs POSIX sockets: it is not built on this platform, "
                  "and its integration test is not registered.")
endif()

# ---------------------------------------------------------------------------
# Tests
# ---------------------------------------------------------------------------
enable_testing()

add_library(pn_test_support STATIC tests/pn_test.c tests/test_support.c)
target_include_directories(pn_test_support PUBLIC tests)
target_link_libraries(pn_test_support PUBLIC pn_core pn_hal_sim)

function(pn_add_test name)
  add_executable(${name} tests/${name}.c)
  target_link_libraries(${name} PRIVATE pn_test_support pn_core pn_hal_sim)
  add_test(NAME ${name} COMMAND ${name})
  set_tests_properties(${name} PROPERTIES TIMEOUT 120)
endfunction()

pn_add_test(test_crc16)
pn_add_test(test_cobs)
pn_add_test(test_protocol)
pn_add_test(test_debounce)
pn_add_test(test_node)
pn_add_test(test_node_timing)
pn_add_test(test_fuzz)

# Integration test: runs the pedal-node-sim executable and talks to it by TCP.
if(UNIX)
  add_executable(test_sim_tcp tests/test_sim_tcp.c tests/pn_test.c)
  target_include_directories(test_sim_tcp PRIVATE tests)
  target_link_libraries(test_sim_tcp PRIVATE pn_core)
  add_test(NAME test_sim_tcp COMMAND test_sim_tcp $<TARGET_FILE:pedal-node-sim>)
  set_tests_properties(test_sim_tcp PROPERTIES TIMEOUT 120)
endif()

# A check that cannot run here is registered all the same, so that CTest shows
# it as "Skipped" with the reason instead of leaving it out without a word.
function(pn_add_skipped_test name reason)
  message(WARNING "${name} will be reported as SKIPPED: ${reason}")
  add_test(NAME ${name}
    COMMAND ${CMAKE_COMMAND} -E echo "PN_SKIPPED: ${name} not run: ${reason}")
  set_tests_properties(${name} PROPERTIES SKIP_REGULAR_EXPRESSION "PN_SKIPPED")
endfunction()

# Static constraints of the portable core (allowed headers, no dynamic memory,
# no floating point, no unexpected external symbols).
add_test(NAME core_source_constraints
  COMMAND ${CMAKE_COMMAND}
          -DPN_SOURCE_DIR=${CMAKE_CURRENT_SOURCE_DIR}
          -P ${CMAKE_CURRENT_SOURCE_DIR}/tests/check_core_sources.cmake)
if(CMAKE_NM)
  add_test(NAME core_external_symbols
    COMMAND ${CMAKE_COMMAND}
            -DPN_NM=${CMAKE_NM}
            -DPN_LIBRARY=$<TARGET_FILE:pn_core>
            -P ${CMAKE_CURRENT_SOURCE_DIR}/tests/check_core_symbols.cmake)
else()
  pn_add_skipped_test(core_external_symbols "nm not found (CMAKE_NM is empty)")
endif()
# No recursion and no indirect call in the core. The call graph comes from
# gcc (-fcallgraph-info), also in the clang configurations when gcc is there.
if(CMAKE_C_COMPILER_ID STREQUAL "GNU")
  set(PN_CALLGRAPH_GCC "${CMAKE_C_COMPILER}")
else()
  find_program(PN_CALLGRAPH_GCC NAMES gcc)
endif()
if(PN_CALLGRAPH_GCC)
  add_test(NAME core_no_recursion
    COMMAND ${CMAKE_COMMAND}
            -DPN_SOURCE_DIR=${CMAKE_CURRENT_SOURCE_DIR}
            -DPN_GCC=${PN_CALLGRAPH_GCC}
            -DPN_WORK_DIR=${CMAKE_CURRENT_BINARY_DIR}/callgraph_check
            -P ${CMAKE_CURRENT_SOURCE_DIR}/tests/check_core_recursion.cmake)
  set_tests_properties(core_no_recursion PROPERTIES SKIP_REGULAR_EXPRESSION "PN_SKIPPED")
else()
  pn_add_skipped_test(core_no_recursion "gcc not found (its -fcallgraph-info gives the call graph)")
endif()

# The verification script must stop with a non-zero status when a
# configuration fails (it is run here with fake compilers and a fake ctest).
if(UNIX)
  find_program(PN_SH NAMES sh)
endif()
if(PN_SH)
  add_test(NAME run_all_checks_reports_failures
    COMMAND ${CMAKE_COMMAND}
            -DPN_SH=${PN_SH}
            -DPN_SCRIPT=${CMAKE_CURRENT_SOURCE_DIR}/tools/run_all_checks.sh
            -DPN_WORK_DIR=${CMAKE_CURRENT_BINARY_DIR}/run_all_checks_check
            -P ${CMAKE_CURRENT_SOURCE_DIR}/tests/check_run_all_checks.cmake)
else()
  pn_add_skipped_test(run_all_checks_reports_failures "no POSIX sh found")
endif()

# The template port must refuse to compile until somebody implements it...
add_test(NAME template_port_is_guarded
  COMMAND ${CMAKE_C_COMPILER} -std=c99 -fsyntax-only
          -I${CMAKE_CURRENT_SOURCE_DIR}/include
          ${CMAKE_CURRENT_SOURCE_DIR}/ports/template/pn_hal_template.c)
set_tests_properties(template_port_is_guarded PROPERTIES
  PASS_REGULAR_EXPRESSION "not implemented: requires a board and its toolchain")
add_test(NAME template_main_is_guarded
  COMMAND ${CMAKE_C_COMPILER} -std=c99 -fsyntax-only
          -I${CMAKE_CURRENT_SOURCE_DIR}/include
          ${CMAKE_CURRENT_SOURCE_DIR}/ports/template/main_template.c)
set_tests_properties(template_main_is_guarded PROPERTIES
  PASS_REGULAR_EXPRESSION "not implemented: requires a board and its toolchain")
# ...and, apart from its guards, it must stay valid C that matches pn_hal.h.
if(CMAKE_NM)
  add_test(NAME template_port_matches_hal
    COMMAND ${CMAKE_COMMAND}
            -DPN_SOURCE_DIR=${CMAKE_CURRENT_SOURCE_DIR}
            -DPN_WORK_DIR=${CMAKE_CURRENT_BINARY_DIR}/template_check
            -DPN_CC=${CMAKE_C_COMPILER}
            -DPN_NM=${CMAKE_NM}
            -P ${CMAKE_CURRENT_SOURCE_DIR}/tests/check_template_port.cmake)
else()
  pn_add_skipped_test(template_port_matches_hal "nm not found (CMAKE_NM is empty)")
endif()

# ---------------------------------------------------------------------------
# Shared vectors of the contracts (optional: written by another component)
# ---------------------------------------------------------------------------
set(PN_VECTOR_FILES
  "${PN_CONTRACT_VECTORS_DIR}/crc16-ccitt-false.json"
  "${PN_CONTRACT_VECTORS_DIR}/cobs.json"
  "${PN_CONTRACT_VECTORS_DIR}/pedal-frames.json")
set(PN_VECTORS_SKIP_REASON "")
foreach(vector_file IN LISTS PN_VECTOR_FILES)
  if(NOT EXISTS "${vector_file}")
    set(PN_VECTORS_SKIP_REASON "missing vector file: ${vector_file}")
  endif()
endforeach()
find_package(Python3 COMPONENTS Interpreter)
if(NOT PN_VECTORS_SKIP_REASON AND NOT Python3_Interpreter_FOUND)
  set(PN_VECTORS_SKIP_REASON "python3 not found (needed to convert the JSON vectors)")
endif()

if(PN_VECTORS_SKIP_REASON)
  message(WARNING "test_shared_vectors will be reported as SKIPPED: ${PN_VECTORS_SKIP_REASON}")
  add_test(NAME test_shared_vectors
    COMMAND ${CMAKE_COMMAND} -E echo
            "PN_SKIPPED: shared contract vectors not checked: ${PN_VECTORS_SKIP_REASON}")
  set_tests_properties(test_shared_vectors PROPERTIES SKIP_REGULAR_EXPRESSION "PN_SKIPPED")
else()
  set(PN_VECTORS_HEADER "${CMAKE_CURRENT_BINARY_DIR}/generated/pn_shared_vectors.h")
  add_custom_command(
    OUTPUT "${PN_VECTORS_HEADER}"
    COMMAND ${CMAKE_COMMAND} -E make_directory "${CMAKE_CURRENT_BINARY_DIR}/generated"
    COMMAND Python3::Interpreter "${CMAKE_CURRENT_SOURCE_DIR}/tools/gen_vectors_header.py"
            --vectors-dir "${PN_CONTRACT_VECTORS_DIR}" --output "${PN_VECTORS_HEADER}"
    DEPENDS ${PN_VECTOR_FILES} "${CMAKE_CURRENT_SOURCE_DIR}/tools/gen_vectors_header.py"
    COMMENT "Converting the shared contract vectors to a C header"
    VERBATIM)
  add_executable(test_shared_vectors tests/test_shared_vectors.c "${PN_VECTORS_HEADER}")
  target_include_directories(test_shared_vectors PRIVATE "${CMAKE_CURRENT_BINARY_DIR}/generated")
  target_link_libraries(test_shared_vectors PRIVATE pn_test_support pn_core pn_hal_sim)
  add_test(NAME test_shared_vectors COMMAND test_shared_vectors)
endif()

# Contract conformance of pedal-node-sim seen from outside: the script has its
# own COBS, CRC and receiver written from the contract, checks them against the
# shared vectors and then talks to the simulator by TCP. It measures real time,
# so it runs alone (RUN_SERIAL) to keep the simulator from being held up.
if(NOT UNIX)
  pn_add_skipped_test(sim_contract_conformance "pedal-node-sim is not built on this platform")
elseif(PN_VECTORS_SKIP_REASON)
  pn_add_skipped_test(sim_contract_conformance "${PN_VECTORS_SKIP_REASON}")
else()
  add_test(NAME sim_contract_conformance
    COMMAND ${Python3_EXECUTABLE} -I
            ${CMAKE_CURRENT_SOURCE_DIR}/tools/check_sim_conformance.py
            $<TARGET_FILE:pedal-node-sim> ${PN_CONTRACT_VECTORS_DIR})
  set_tests_properties(sim_contract_conformance PROPERTIES
    TIMEOUT 120 RUN_SERIAL TRUE SKIP_REGULAR_EXPRESSION "PN_SKIPPED")
endif()
