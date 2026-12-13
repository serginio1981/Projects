# Checks that tools/run_all_checks.sh reports a failing configuration: it must
# exit with a non-zero status and must not print its final "passed" line when
# CTest fails in any configuration, and it must pass when all four pass.
#
# The script is run with fake gcc, clang, cmake and ctest first in PATH, so
# that the check takes milliseconds and does not build anything. The fake
# ctest fails in the build directory named by PN_FAKE_CTEST_FAIL_IN.
#
# Usage: cmake -DPN_SH=<sh> -DPN_SCRIPT=<run_all_checks.sh>
#              -DPN_WORK_DIR=<scratch dir> -P check_run_all_checks.cmake

cmake_minimum_required(VERSION 3.16)

foreach(var PN_SH PN_SCRIPT PN_WORK_DIR)
  if(NOT ${var})
    message(FATAL_ERROR "${var} is not set")
  endif()
endforeach()

file(REMOVE_RECURSE "${PN_WORK_DIR}")
set(stage "${PN_WORK_DIR}/stage")
set(bin "${PN_WORK_DIR}/bin")
file(MAKE_DIRECTORY "${stage}" "${bin}")

file(WRITE "${stage}/gcc" "#!/bin/sh\necho \"fake gcc 1.0\"\n")
file(WRITE "${stage}/clang" "#!/bin/sh\necho \"fake clang 1.0\"\n")
file(WRITE "${stage}/cmake"
  "#!/bin/sh\n"
  "while [ $# -gt 0 ]; do\n"
  "  if [ \"$1\" = -B ]; then mkdir -p \"$2\"; fi\n"
  "  shift\n"
  "done\n"
  "exit 0\n")
file(WRITE "${stage}/ctest"
  "#!/bin/sh\n"
  "here=$(basename \"$(pwd)\")\n"
  "if [ \"$here\" = \"\${PN_FAKE_CTEST_FAIL_IN:-}\" ]; then\n"
  "  echo \"fake ctest in $here: 0% tests passed, 1 tests failed out of 1\"\n"
  "  exit 8\n"
  "fi\n"
  "echo \"fake ctest in $here: 100% tests passed, 0 tests failed out of 1\"\n")
file(COPY "${stage}/gcc" "${stage}/clang" "${stage}/cmake" "${stage}/ctest"
  DESTINATION "${bin}"
  FILE_PERMISSIONS OWNER_READ OWNER_WRITE OWNER_EXECUTE GROUP_READ GROUP_EXECUTE)

set(problems "")

# Runs the script; fail_in is the build directory whose CTest fails ("" for none).
function(run_case label fail_in out_rc out_text)
  execute_process(
    COMMAND "${CMAKE_COMMAND}" -E env "PATH=${bin}:$ENV{PATH}"
            "PN_FAKE_CTEST_FAIL_IN=${fail_in}"
            "${PN_SH}" "${PN_SCRIPT}" "${PN_WORK_DIR}/${label}"
    RESULT_VARIABLE rc
    OUTPUT_VARIABLE out
    ERROR_VARIABLE err)
  set(${out_rc} "${rc}" PARENT_SCOPE)
  set(${out_text} "${out}${err}" PARENT_SCOPE)
endfunction()

run_case(all_pass "" rc text)
if(NOT rc EQUAL 0)
  list(APPEND problems "all configurations pass: exit status ${rc}, expected 0")
endif()
if(NOT text MATCHES "==== all four configurations passed")
  list(APPEND problems "all configurations pass: the final line is missing")
endif()
foreach(name gcc gcc-san clang clang-san)
  if(NOT text MATCHES "fake ctest in ${name}: 100%")
    list(APPEND problems "all configurations pass: CTest did not run in ${name}")
  endif()
endforeach()

foreach(fail_in gcc clang-san)
  run_case(fail_${fail_in} "${fail_in}" rc text)
  if(rc EQUAL 0)
    list(APPEND problems "CTest fails in ${fail_in}: exit status 0, expected non-zero")
  endif()
  if(text MATCHES "all four configurations passed")
    list(APPEND problems "CTest fails in ${fail_in}: the script still says that all passed")
  endif()
  if(NOT text MATCHES "${fail_in}: CTest failed")
    list(APPEND problems "CTest fails in ${fail_in}: no failure message")
  endif()
endforeach()
# A failure stops the run: nothing after gcc is tested when gcc fails.
run_case(stop_early "gcc" rc text)
if(text MATCHES "fake ctest in gcc-san")
  list(APPEND problems "CTest fails in gcc: the script went on with gcc-san")
endif()

if(problems)
  string(REPLACE ";" "\n  " report "${problems}")
  message(FATAL_ERROR "tools/run_all_checks.sh does not report failures correctly:\n  ${report}")
endif()
message(STATUS "tools/run_all_checks.sh: passes when the four configurations pass, "
               "stops with a non-zero status when one fails")
