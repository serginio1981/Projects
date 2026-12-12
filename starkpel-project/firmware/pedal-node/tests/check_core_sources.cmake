# Static constraints of the portable core (include/ and src/), checked on the
# source text with comments removed:
#
#   - the only system headers are <stdint.h>, <stddef.h>, <stdbool.h> and
#     <string.h>; any other #include must be a header of this component;
#   - no dynamic memory (malloc, calloc, realloc, free, alloca);
#   - no floating point (float, double, floating literals);
#   - no standard I/O, no process control.
#
# Recursion is not checked here (it would need a call graph).
#
# Usage: cmake -DPN_SOURCE_DIR=<pedal-node dir> -P check_core_sources.cmake

cmake_minimum_required(VERSION 3.16)

if(NOT PN_SOURCE_DIR)
  message(FATAL_ERROR "PN_SOURCE_DIR is not set")
endif()

file(GLOB core_files "${PN_SOURCE_DIR}/include/*.h" "${PN_SOURCE_DIR}/src/*.c")
list(LENGTH core_files core_file_count)
if(core_file_count LESS 11)
  message(FATAL_ERROR "expected at least 11 core files (6 headers, 5 sources) under "
                      "${PN_SOURCE_DIR}, found ${core_file_count}")
endif()

set(allowed_system_headers "stdint.h" "stddef.h" "stdbool.h" "string.h")
set(forbidden_words
    malloc calloc realloc free alloca
    float double
    printf fprintf sprintf snprintf puts putchar fopen
    exit abort setjmp longjmp)

set(problems "")
set(include_count 0)

foreach(path IN LISTS core_files)
  file(READ "${path}" text)
  get_filename_component(name "${path}" NAME)

  # Characters that are special to CMake lists must not survive in the text.
  string(REPLACE ";" " " text "${text}")
  string(REPLACE "[" "(" text "${text}")
  string(REPLACE "]" ")" text "${text}")
  # Remove block comments, then line comments.
  string(REGEX REPLACE "/\\*([^*]|\\*+[^*/])*\\*+/" " " text "${text}")
  string(REGEX REPLACE "//[^\n]*" " " text "${text}")

  # Includes.
  string(REGEX MATCHALL "#[ \t]*include[ \t]*[<\"][^>\"\n]*[>\"]" includes "${text}")
  foreach(inc IN LISTS includes)
    math(EXPR include_count "${include_count} + 1")
    if(inc MATCHES "<([^>]*)>")
      if(NOT "${CMAKE_MATCH_1}" IN_LIST allowed_system_headers)
        list(APPEND problems "${name}: system header <${CMAKE_MATCH_1}> is not allowed")
      endif()
    elseif(inc MATCHES "\"([^\"]*)\"")
      if(NOT EXISTS "${PN_SOURCE_DIR}/include/${CMAKE_MATCH_1}")
        list(APPEND problems "${name}: \"${CMAKE_MATCH_1}\" is not a header of include/")
      endif()
    endif()
  endforeach()

  # Forbidden identifiers (whole words).
  foreach(word IN LISTS forbidden_words)
    if(text MATCHES "(^|[^A-Za-z0-9_])${word}([^A-Za-z0-9_]|$)")
      list(APPEND problems "${name}: uses '${word}'")
    endif()
  endforeach()

  # Floating literals: digits '.' digits, or an exponent after digits. String
  # literals of the core contain no digits with dots, so the text is checked
  # as it is.
  if(text MATCHES "(^|[^A-Za-z0-9_.])[0-9]+\\.[0-9]*([eE][-+]?[0-9]+)?[fFlL]?([^A-Za-z0-9_]|$)")
    list(APPEND problems "${name}: floating-point literal '${CMAKE_MATCH_0}'")
  endif()
  if(text MATCHES "(^|[^A-Za-z0-9_.])[0-9]+[eE][-+]?[0-9]+")
    list(APPEND problems "${name}: floating-point literal '${CMAKE_MATCH_0}'")
  endif()
endforeach()

# Guard against a check that silently looks at nothing.
if(include_count LESS 10)
  list(APPEND problems "only ${include_count} #include lines were found: the scan is broken")
endif()

if(problems)
  string(REPLACE ";" "\n  " report "${problems}")
  message(FATAL_ERROR "core source constraints violated:\n  ${report}")
endif()
message(STATUS "core source constraints: ${core_file_count} files, "
               "${include_count} #include lines checked, no violation")
