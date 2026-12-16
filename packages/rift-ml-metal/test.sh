#!/bin/sh
# Optional checks on a Mac with a Metal device and the Apple SDK.
set -eu
cd "$(dirname "$0")/../.."
rift=${RIFT:-rift}
sh packages/rift-ml-metal/build.sh
export DYLD_LIBRARY_PATH="$PWD/target/rift-ml"
export LIBRARY_PATH="$PWD/target/rift-ml"
set -- packages/rift-ml/ml.rift packages/rift-ml-metal
"$rift" check "$@"
"$rift" run --tasks 4 --entry metal_check.concurrent "$@"
trace=$(mktemp "$PWD/target/rift-ml/trace.XXXXXXXX")
trap 'unlink "$trace"' EXIT
"$rift" run --record "$trace" --entry metal_check.main "$@"
env -u DYLD_LIBRARY_PATH "$rift" run --replay "$trace" --entry metal_check.main "$@"
"$rift" build --aot-c --entry metal_check.main "$@" -o target/rift-ml/metal-check
target/rift-ml/metal-check
"$rift" run --entry benchmark.main "$@"
"$rift" run --entry evaluate.main "$@"
