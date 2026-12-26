#!/bin/sh
# Builds the macOS shim. Needs macOS 14 or later and the Xcode command line tools.
set -eu
cd "$(dirname "$0")/../.."
mkdir -p target/rift-native
xcrun clang -O2 -fobjc-arc -fobjc-arc-exceptions -Wall -Wextra -Werror -mmacosx-version-min=14.0 \
  -dynamiclib -framework AppKit -framework Metal -framework QuartzCore -framework ImageIO \
  -framework CoreGraphics -framework CoreText -framework Security -framework Carbon \
  -framework Accelerate -framework AVFoundation -framework MetalPerformanceShaders -framework CoreMedia -framework CoreVideo packages/rift-native/shim/rift_native_macos.m \
  -o target/rift-native/librift_native.dylib
