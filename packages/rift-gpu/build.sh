#!/bin/sh
# Builds the library for macOS. Needs macOS 15 or later and the Xcode command line tools.
set -eu
cd "$(dirname "$0")/../.."
mkdir -p target/rift-gpu
xcrun clang -std=gnu23 -O2 -fobjc-arc -fobjc-arc-exceptions -Wall -Wextra -Werror -mmacosx-version-min=15.0 \
  -dynamiclib -framework AppKit -framework Metal -framework QuartzCore -framework ImageIO -framework CoreGraphics \
  packages/rift-gpu/shim/rift_gpu_macos.m -o target/rift-gpu/librift_gpu.dylib
