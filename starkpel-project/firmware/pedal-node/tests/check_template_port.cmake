# The template port (ports/template/) cannot be compiled as it is: every
# function carries an #error. This script checks that, apart from those
# guards, the skeleton is still valid C that matches include/pn_hal.h:
#
#   1. it removes the #error lines from a copy of pn_hal_template.c and of
#      main_template.c;
#   2. it compiles the copies (missing return values are expected: the
#      bodies are empty on purpose, and nothing is linked or run);
#   3. it checks that the copy of pn_hal_template.c defines the 8 HAL
#      functions, with the prototypes of pn_hal.h (a mismatch would be a
#      compile error).
#
# Usage: cmake -DPN_SOURCE_DIR=<dir> -DPN_WORK_DIR=<dir> -DPN_CC=<compiler>
#              -DPN_NM=<nm> -P check_template_port.cmake

cmake_minimum_required(VERSION 3.16)

foreach(var PN_SOURCE_DIR PN_WORK_DIR PN_CC PN_NM)
  if(NOT ${var})
    message(FATAL_ERROR "${var} is not set")
  endif()
endforeach()

file(MAKE_DIRECTORY "${PN_WORK_DIR}")

function(strip_and_compile name out_object)
  # The text is handled as one string (never as a CMake list), so the
  # semicolons of the C code need no escaping.
  file(READ "${PN_SOURCE_DIR}/ports/template/${name}.c" text)
  string(REGEX MATCHALL "\n#error" guards "${text}")
  list(LENGTH guards removed)
  string(REGEX REPLACE "\n#error[^\n]*" "" kept "${text}")
  if(kept MATCHES "\n[ \t]+#[ \t]*error")
    message(FATAL_ERROR "${name}.c: an #error directive is not at the start of a line")
  endif()
  if(removed LESS 3)
    message(FATAL_ERROR "${name}.c: expected at least 3 #error guards, found ${removed}")
  endif()
  set(copy "${PN_WORK_DIR}/${name}_without_guards.c")
  file(WRITE "${copy}" "${kept}")
  execute_process(
    COMMAND "${PN_CC}" -std=c99 -pedantic -Wall -Wextra -Wno-return-type
            "-I${PN_SOURCE_DIR}/include" -c "${copy}" -o "${copy}.o"
    OUTPUT_VARIABLE out
    ERROR_VARIABLE err
    RESULT_VARIABLE result)
  if(NOT result EQUAL 0)
    message(FATAL_ERROR "${name}.c is not valid C once its #error guards are removed:\n${err}")
  endif()
  if(err MATCHES "warning")
    message(FATAL_ERROR "${name}.c gives warnings once its #error guards are removed:\n${err}")
  endif()
  set(${out_object} "${copy}.o" PARENT_SCOPE)
  message(STATUS "${name}.c: ${removed} #error guards; valid C without them")
endfunction()

strip_and_compile(pn_hal_template hal_object)
strip_and_compile(main_template main_object)

execute_process(
  COMMAND "${PN_NM}" "${hal_object}"
  OUTPUT_VARIABLE nm_out
  RESULT_VARIABLE nm_result)
if(NOT nm_result EQUAL 0)
  message(FATAL_ERROR "nm failed on ${hal_object}")
endif()
foreach(fn pn_hal_millis pn_hal_read_inputs pn_hal_set_led pn_hal_serial_write
           pn_hal_serial_read pn_hal_watchdog_feed pn_hal_reset_cause pn_hal_get_identity)
  if(NOT nm_out MATCHES "[0-9A-Fa-f]+ +T +${fn}(\n|$)")
    message(FATAL_ERROR "pn_hal_template.c does not define ${fn}")
  endif()
endforeach()
message(STATUS "pn_hal_template.c defines the 8 HAL functions with the prototypes of pn_hal.h")
