#!/bin/sh
# Builds and tests the firmware in the four host configurations:
# gcc and clang, each with and without AddressSanitizer + UBSan.
#
#     tools/run_all_checks.sh [build-root]
#
# The build trees go to <build-root>/<compiler>[-san] (default: ./build under
# the component directory). Exits with a non-zero status at the first
# configuration that fails to configure, build or pass its tests.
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
        (cd "$dir" && ctest --output-on-failure -j "$jobs") | tail -n 22
    done
done
echo "==== all four configurations passed"
