#!/bin/sh
# Builds and tests the firmware in the four host configurations:
# gcc and clang, each with and without AddressSanitizer + UBSan.
#
#     tools/run_all_checks.sh [build-root]
#
# The build trees go to <build-root>/<compiler>[-san] (default: ./build under
# the component directory). Each configuration prints the last lines of its
# CTest output; the whole output is kept in <build-root>/<name>/ctest.log.
# Exits with a non-zero status at the first configuration that fails to
# configure, build or pass its tests, and prints the final "all four
# configurations passed" line only when the four have passed.
#
# PN_CLANG_CFLAGS: extra flags for the clang builds only. Needed where the
# sanitizer runtime of clang is not in its default resource directory, e.g.
#     PN_CLANG_CFLAGS="-resource-dir /path/to/resource-dir" tools/run_all_checks.sh
set -eu

src_dir=$(CDPATH= cd -- "$(dirname -- "$0")/.." && pwd)
build_root=${1:-"$src_dir/build"}
jobs=$(getconf _NPROCESSORS_ONLN 2>/dev/null || echo 2)

for cc in gcc clang; do
    if ! command -v "$cc" >/dev/null 2>&1; then
        echo "run_all_checks: compiler '$cc' not found" >&2
        exit 1
    fi
    for san in OFF ON; do
        name=$cc
        if [ "$san" = ON ]; then
            name=$cc-san
        fi
        dir=$build_root/$name
        echo "==== $name: $("$cc" --version | head -n 1)"
        extra=
        if [ "$cc" = clang ]; then
            extra=${PN_CLANG_CFLAGS:-}
        fi
        cmake -S "$src_dir" -B "$dir" -DCMAKE_C_COMPILER="$cc" -DPN_SANITIZE="$san" \
            -DCMAKE_C_FLAGS="$extra" >/dev/null
        cmake --build "$dir" -j "$jobs" >/dev/null
        # No pipeline here: /bin/sh has no pipefail, and the status of
        # "ctest | tail" would be the one of tail.
        status=0
        (cd "$dir" && ctest --output-on-failure -j "$jobs") >"$dir/ctest.log" 2>&1 || status=$?
        tail -n 22 "$dir/ctest.log"
        if [ "$status" -ne 0 ]; then
            echo "run_all_checks: $name: CTest failed (exit status $status), see $dir/ctest.log" >&2
            exit 1
        fi
    done
done
echo "==== all four configurations passed"
