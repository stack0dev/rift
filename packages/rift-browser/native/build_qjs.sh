#!/usr/bin/env sh
# Builds `target/rift-browser/librift_browser_qjs.{dylib,so}` by fetching (if needed)
# and compiling QuickJS-NG together with `native/qjs_bridge.c`.
set -eu

ROOT="$(CDPATH= cd -- "$(dirname -- "$0")/../../.." && pwd)"
NATIVE_DIR="$ROOT/packages/rift-browser/native"
OUT_DIR="$ROOT/target/rift-browser"
QJS_CACHE="$OUT_DIR/quickjs-ng"
QJS_TAG="v0.9.0"

mkdir -p "$OUT_DIR"

if [ ! -f "$QJS_CACHE/quickjs.c" ]; then
  echo "Fetching QuickJS-NG ($QJS_TAG) into $QJS_CACHE..."
  rm -rf "$QJS_CACHE"
  git clone --depth 1 --branch "$QJS_TAG" https://github.com/quickjs-ng/quickjs.git "$QJS_CACHE"
fi

UNAME="$(uname -s)"
if [ "$UNAME" = "Darwin" ]; then
  OUT_LIB="$OUT_DIR/librift_browser_qjs.dylib"
  SHARED_FLAG="-dynamiclib"
else
  OUT_LIB="$OUT_DIR/librift_browser_qjs.so"
  SHARED_FLAG="-shared -fPIC"
fi

echo "Compiling $OUT_LIB..."
cc -O2 $SHARED_FLAG \
  -I"$QJS_CACHE" \
  -D_GNU_SOURCE \
  "$NATIVE_DIR/qjs_bridge.c" \
  "$QJS_CACHE/quickjs.c" \
  "$QJS_CACHE/cutils.c" \
  "$QJS_CACHE/libregexp.c" \
  "$QJS_CACHE/libunicode.c" \
  "$QJS_CACHE/libbf.c" \
  -lm -lpthread \
  -o "$OUT_LIB"

echo "Built $OUT_LIB ($(wc -c < "$OUT_LIB" | tr -d ' ') bytes)"
