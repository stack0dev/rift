#!/bin/sh
set -eu
cd "$(dirname "$0")/../../.."
mkdir -p target/rift-engine
xcrun clang -O3 -fobjc-arc -Wall -Wextra -Werror -dynamiclib \
  -framework Cocoa -framework QuartzCore -framework Metal \
  packages/rift-engine/native/engine_host.m \
  -o target/rift-engine/librift_engine_host.dylib
echo "built target/rift-engine/librift_engine_host.dylib"
