# Link-level constraint of the portable core: the only symbols that the
# library libpn_core.a needs from outside are the HAL functions and the
# <string.h> functions it is allowed to use. Anything else (malloc, printf,
# a soft-float helper such as __adddf3, ...) fails this test.
#
# Symbols added by the build itself are tolerated: sanitizer runtime entry
# points, the stack protector and the position-independent-code table.
#
# Usage: cmake -DPN_NM=<nm> -DPN_LIBRARY=<libpn_core.a> -P check_core_symbols.cmake

cmake_minimum_required(VERSION 3.16)

if(NOT PN_NM OR NOT PN_LIBRARY)
  message(FATAL_ERROR "PN_NM and PN_LIBRARY must be set")
endif()

execute_process(
  COMMAND "${PN_NM}" "${PN_LIBRARY}"
  OUTPUT_VARIABLE nm_out
  ERROR_VARIABLE nm_err
  RESULT_VARIABLE nm_result)
if(NOT nm_result EQUAL 0)
  message(FATAL_ERROR "nm failed on ${PN_LIBRARY}: ${nm_err}")
endif()

set(allowed_external
    pn_hal_millis
    pn_hal_read_inputs
    pn_hal_set_led
    pn_hal_serial_write
    pn_hal_serial_read
    pn_hal_watchdog_feed
    pn_hal_reset_cause
    pn_hal_get_identity
    memcpy
    memset
    memmove
    memcmp)
set(allowed_prefixes "__asan_" "__ubsan_" "__sanitizer_" "__msan_" "__tsan_")
set(allowed_build_symbols "__stack_chk_fail" "__stack_chk_guard" "_GLOBAL_OFFSET_TABLE_")

string(REPLACE ";" " " nm_out "${nm_out}")
string(REPLACE "\n" ";" nm_lines "${nm_out}")

set(defined "")
set(undefined "")
foreach(line IN LISTS nm_lines)
  if(line MATCHES "^ +U +([^ ]+)$")
    list(APPEND undefined "${CMAKE_MATCH_1}")
  elseif(line MATCHES "^[0-9A-Fa-f]+ +[A-TV-Za-tv-z] +([^ ]+)$")
    list(APPEND defined "${CMAKE_MATCH_1}")
  endif()
endforeach()
list(REMOVE_DUPLICATES undefined)
list(LENGTH defined defined_count)
if(defined_count LESS 10)
  message(FATAL_ERROR "nm listed only ${defined_count} defined symbols in ${PN_LIBRARY}: "
                      "the scan is broken")
endif()

set(problems "")
set(hal_used 0)
foreach(sym IN LISTS undefined)
  if(sym IN_LIST defined)
    continue() # defined by another object of the same library
  endif()
  if(sym MATCHES "^pn_hal_")
    math(EXPR hal_used "${hal_used} + 1")
  endif()
  if(sym IN_LIST allowed_external OR sym IN_LIST allowed_build_symbols)
    continue()
  endif()
  set(tolerated FALSE)
  foreach(prefix IN LISTS allowed_prefixes)
    string(FIND "${sym}" "${prefix}" at)
    if(at EQUAL 0)
      set(tolerated TRUE)
    endif()
  endforeach()
  if(NOT tolerated)
    list(APPEND problems "${sym}")
  endif()
endforeach()

if(NOT hal_used EQUAL 8)
  list(APPEND problems "(expected the 8 HAL functions among the undefined symbols, found ${hal_used})")
endif()

if(problems)
  string(REPLACE ";" "\n  " report "${problems}")
  message(FATAL_ERROR "libpn_core needs symbols it must not depend on:\n  ${report}")
endif()
message(STATUS "core external symbols: only the 8 HAL functions and <string.h> functions")
