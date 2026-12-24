#!/bin/sh
# film.sh FILE.rift COMMAND ARGS… : checks a film program, then runs its `main`. The commands are
# those of desk.rift. RIFT is the compiler, `rift` when it is not set.
set -eu
test $# -ge 1 || { echo "use: film.sh FILE.rift COMMAND ARGS…"; exit 2; }
case $1 in /*) file=$1 ;; *) file=$PWD/$1 ;; esac
shift
here=$PWD
cd "$(dirname "$0")/../.."
rift=${RIFT:-rift}
packages="packages/rift-ui packages/rift-native packages/rift-film"
case $file in "$PWD"/packages/rift-film/*) own="" ;; *) own=$file ;; esac
library=target/rift-native/librift_native.dylib
test -f "$library" && test -z "$(find packages/rift-native/shim -newer "$library")" || sh packages/rift-native/build.sh
found=$("$rift" check $packages ${own:+"$own"} 2>&1) || { echo "$found" | grep -v '^stops' | head -60; exit 1; }
module=$(sed -n 's/^module //p' "$file" | head -1)
# The command, a file name of it, and the rest: a path starts in the folder of the caller.
count=$#
while [ "$count" -gt 0 ]; do
  case $1 in *.png | *.mp4) case $1 in /*) set -- "$@" "$1" ;; *) set -- "$@" "$here/$1" ;; esac ;; *) set -- "$@" "$1" ;; esac
  shift
  count=$((count - 1))
done
export DYLD_LIBRARY_PATH="$PWD/target/rift-native"
exec "$rift" run --entry "$module.main" $packages ${own:+"$own"} -- "$@"
