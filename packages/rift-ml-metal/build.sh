#!/bin/sh
set -eu
cd "$(dirname "$0")/../.."
mkdir -p target/rift-ml
xcrun clang -O3 -fobjc-arc -fobjc-arc-exceptions -Wall -Wextra -Werror -dynamiclib \
  -framework Foundation -framework Metal -framework MetalPerformanceShaders \
  -framework MetalPerformanceShadersGraph packages/rift-ml-metal/metal.m \
  -o target/rift-ml/librift_metal.dylib
