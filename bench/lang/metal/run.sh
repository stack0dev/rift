#!/bin/sh
# Run from the Rift root on an ARM64 host with a native ARM64 Docker engine.
set -eu
case "$(uname -m)" in arm64|aarch64) ;; *) echo "Use an ARM64 host" >&2; exit 2;; esac
case "$(docker info --format '{{.Architecture}}')" in arm64|aarch64) ;; *) echo "Use a native ARM64 Docker engine" >&2; exit 2;; esac
src=$(cd "$(dirname "$0")" && pwd)
rev=b7521ab056ede72207ef7fc7a0468c8b483d1cd7
if [ -z "${RIFT_BIN:-}" ]; then
    cargo build --release
    RIFT_BIN="$PWD/target/release/rift"
fi
dir=$(mktemp -d "$PWD/target/metal-pair.XXXXXXXX")
echo "Writing $dir"
mkdir "$dir/inputs"
docker build --platform linux/amd64 -t rift-metal-build-v2:local - < "$src/Dockerfile"
docker build --platform linux/arm64 -t rift-metal-run:local - < "$src/Dockerfile"
git init -q "$dir/compiler"
(
    cd "$dir/compiler"
    git remote add origin https://github.com/ParkerrDev/metal-lang.git
    git sparse-checkout set src native/aarch64 native/task
    git fetch --depth=1 --filter=blob:none origin "$rev"
    git checkout --detach FETCH_HEAD
    test "$(git rev-parse HEAD)" = "$rev"
    mkdir -p build
    cp "$src"/*.metl build/
    clang --target=aarch64-linux-gnu -c native/aarch64/templates.s -o build/arm-templates.o
    docker run --network none --rm --platform linux/amd64 -v "$PWD:/metal" -w /metal rift-metal-build-v2:local sh -ec '
        LC_ALL=C readelf -rW build/arm-templates.o | grep -Fxq "There are no relocations in this file."
        objcopy -I elf64-little -O binary --only-section=.text build/arm-templates.o build/arm-templates.bin
        mkdir -p .venv/bin
        ln -s /opt/solver/bin/z3 .venv/bin/z3
        make cross
        for job in modulo random threshold bitmix branch lookup; do
            ./kern-cross build build/$job.metl --target aarch64 -o build/metal-$job
        done
    '
    cp build/metal-* "$dir/inputs/"
)
for job in modulo random threshold bitmix branch lookup; do
    "$RIFT_BIN" build "$src/$job.rift" --emit-c "$dir/inputs/$job.c"
done
cp "$src/measure.py" "$dir/inputs/"
# Neither the host mount nor the compiler runs in a timed interval.
docker run --network none --rm --platform linux/arm64 -v "$dir/inputs:/inputs:ro" -v "$dir:/output" rift-metal-run:local sh -ec '
    cd /tmp
    cp /inputs/* .
    gcc --version | head -1
    for link in default static; do
        flags=""
        variant=dynamic
        if test "$link" = static; then flags="-static"; variant=static; fi
        for job in modulo random threshold bitmix branch lookup; do
            gcc -O3 -std=c99 $flags "$job.c" -o "rift-$job" -lm -pthread -ldl
            cp "rift-$job" "$variant-$job"
        done
        sha256sum *.c metal-* rift-* > /output/$link.sha256
        timeout 240 python3 measure.py > /output/$link.csv
        python3 measure.py /output/$link.csv
    done
    sha256sum dynamic-* static-* > /output/linking.sha256
    timeout 60 python3 measure.py --linking > /output/linking.csv
    python3 measure.py --linking /output/linking.csv
'
