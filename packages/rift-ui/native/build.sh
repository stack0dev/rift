#!/bin/sh
set -eu
cd "$(dirname "$0")/../../.."
mkdir -p target/rift-ui
xcrun clang -O3 -fobjc-arc -Wall -Wextra -Werror -dynamiclib \
  -framework Cocoa -framework QuartzCore -framework Metal \
  packages/rift-ui/native/host.m \
  -o target/rift-ui/librift_ui_host.dylib
echo "built target/rift-ui/librift_ui_host.dylib"
