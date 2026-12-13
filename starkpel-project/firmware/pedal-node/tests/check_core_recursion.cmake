# Checks that the portable core (src/*.c) has no recursion, direct or through
# other functions, and no indirect calls (which a call graph cannot follow).
#
# Each source is compiled with gcc -fcallgraph-info, which writes the call
# graph of the file (one "node" per function, one "edge" per call) next to the
# object. The edges of the five files are merged (static functions keep their
# file prefix, external ones are matched by name) and pruned: a function that
# calls nothing that is still in the graph is removed, until nothing changes.
# What remains is a cycle.
#
# Before looking at the core, the same procedure is run on a small file with
# a two-function cycle, to prove that the check can see one.
#
# If the compiler does not support -fcallgraph-info, the check prints a line
# with PN_SKIPPED (CTest then reports it as skipped) instead of passing.
#
# Usage: cmake -DPN_SOURCE_DIR=<pedal-node dir> -DPN_GCC=<gcc>
#              -DPN_WORK_DIR=<scratch dir> -P check_core_recursion.cmake

cmake_minimum_required(VERSION 3.16)

foreach(var PN_SOURCE_DIR PN_GCC PN_WORK_DIR)
  if(NOT ${var})
    message(FATAL_ERROR "${var} is not set")
  endif()
endforeach()

file(REMOVE_RECURSE "${PN_WORK_DIR}")
file(MAKE_DIRECTORY "${PN_WORK_DIR}")

# Compiles one file and appends "caller>callee" pairs to the variable named
# by out_edges. Sets <out_ok> to FALSE if no call graph was produced.
function(call_graph_of source tag out_edges out_ok)
  set(object "${PN_WORK_DIR}/${tag}.o")
  execute_process(
    COMMAND "${PN_GCC}" -std=c99 -O0 -fcallgraph-info "-I${PN_SOURCE_DIR}/include"
            -c "${source}" -o "${object}"
    RESULT_VARIABLE rc
    OUTPUT_VARIABLE out
    ERROR_VARIABLE err)
  if(NOT rc EQUAL 0 OR NOT EXISTS "${PN_WORK_DIR}/${tag}.ci")
    set(${out_ok} FALSE PARENT_SCOPE)
    return()
  endif()
  file(STRINGS "${PN_WORK_DIR}/${tag}.ci" lines REGEX "^edge:")
  set(edges "${${out_edges}}")
  foreach(line IN LISTS lines)
    if(line MATCHES "sourcename: \"([^\"]*)\" targetname: \"([^\"]*)\"")
      # File prefixes (static functions) are kept but made list-safe.
      set(from "${CMAKE_MATCH_1}")
      set(to "${CMAKE_MATCH_2}")
      string(REPLACE "${PN_SOURCE_DIR}/src/" "" from "${from}")
      string(REPLACE "${PN_SOURCE_DIR}/src/" "" to "${to}")
      string(REPLACE ";" "_" from "${from}")
      string(REPLACE ";" "_" to "${to}")
      list(APPEND edges "${from}>${to}")
    endif()
  endforeach()
  set(${out_edges} "${edges}" PARENT_SCOPE)
  set(${out_ok} TRUE PARENT_SCOPE)
endfunction()

# Prunes the graph; sets <out_cycle> to the functions left (empty if none).
function(remaining_cycle edges out_cycle)
  set(nodes "")
  foreach(edge IN LISTS edges)
    string(REPLACE ">" ";" pair "${edge}")
    list(GET pair 0 from)
    list(APPEND nodes "${from}")
  endforeach()
  list(REMOVE_DUPLICATES nodes)
  set(changed TRUE)
  while(changed)
    set(changed FALSE)
    set(kept "")
    foreach(node IN LISTS nodes)
      set(calls_live FALSE)
      foreach(edge IN LISTS edges)
        string(REPLACE ">" ";" pair "${edge}")
        list(GET pair 0 from)
        list(GET pair 1 to)
        if(from STREQUAL node AND to IN_LIST nodes)
          set(calls_live TRUE)
          break()
        endif()
      endforeach()
      if(calls_live)
        list(APPEND kept "${node}")
      else()
        set(changed TRUE)
      endif()
    endforeach()
    set(nodes "${kept}")
  endwhile()
  # Then drop the callers of a cycle: functions that nothing left calls.
  set(changed TRUE)
  while(changed)
    set(changed FALSE)
    set(kept "")
    foreach(node IN LISTS nodes)
      set(called FALSE)
      foreach(edge IN LISTS edges)
        string(REPLACE ">" ";" pair "${edge}")
        list(GET pair 0 from)
        list(GET pair 1 to)
        if(to STREQUAL node AND from IN_LIST nodes)
          set(called TRUE)
          break()
        endif()
      endforeach()
      if(called)
        list(APPEND kept "${node}")
      else()
        set(changed TRUE)
      endif()
    endforeach()
    set(nodes "${kept}")
  endwhile()
  set(${out_cycle} "${nodes}" PARENT_SCOPE)
endfunction()

# 1. Positive control: the check must find a known cycle.
file(WRITE "${PN_WORK_DIR}/control.c"
  "int pn_control_g(int x);\n"
  "static int pn_control_h(int x) { return x + 1; }\n"
  "int pn_control_f(int x) { return (x > 0) ? pn_control_g(x - 1) : pn_control_h(x); }\n"
  "int pn_control_g(int x) { return pn_control_f(x); }\n")
set(control_edges "")
call_graph_of("${PN_WORK_DIR}/control.c" control control_edges ok)
if(NOT ok)
  message("PN_SKIPPED: ${PN_GCC} does not produce a call graph with -fcallgraph-info; "
          "the absence of recursion is not checked")
  return()
endif()
remaining_cycle("${control_edges}" control_cycle)
list(SORT control_cycle)
if(NOT control_cycle STREQUAL "pn_control_f;pn_control_g")
  message(FATAL_ERROR "the recursion check does not see the cycle of its control file "
                      "(found: '${control_cycle}'): the check is broken")
endif()

# 2. The core.
file(GLOB core_sources "${PN_SOURCE_DIR}/src/*.c")
list(LENGTH core_sources source_count)
if(source_count LESS 5)
  message(FATAL_ERROR "expected at least 5 core sources, found ${source_count}")
endif()
set(core_edges "")
foreach(source IN LISTS core_sources)
  get_filename_component(tag "${source}" NAME_WE)
  call_graph_of("${source}" "core_${tag}" core_edges ok)
  if(NOT ok)
    message(FATAL_ERROR "no call graph for ${source}")
  endif()
endforeach()
list(LENGTH core_edges edge_count)
if(edge_count LESS 50)
  message(FATAL_ERROR "only ${edge_count} calls found in the core: the scan is broken")
endif()

set(problems "")
foreach(edge IN LISTS core_edges)
  if(edge MATCHES ">__indirect_call$")
    list(APPEND problems "indirect call: ${edge}")
  endif()
endforeach()
remaining_cycle("${core_edges}" core_cycle)
if(core_cycle)
  string(REPLACE ";" ", " cycle_text "${core_cycle}")
  list(APPEND problems "recursion through: ${cycle_text}")
endif()
if(problems)
  string(REPLACE ";" "\n  " report "${problems}")
  message(FATAL_ERROR "core call graph:\n  ${report}")
endif()
message(STATUS "core call graph: ${source_count} files, ${edge_count} calls, "
               "no recursion, no indirect call")
