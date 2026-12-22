# Rift AOT and Metal on ARM64

The test compares six integer loops. Both compilers produced ARM64 Linux executables.
Each invocation reads one decimal iteration count and prints one result.
The language drivers handle input and output. Both programs use the same integer
operations on the measured inputs. Only valid decimal arguments from 0 to
100,000,000 are in scope.

| Program | Work in one iteration | Rift | Metal |
|---|---|---|---|
| modulo | Add seven times the index. Take the remainder modulo 1,000,000,007. | [source](modulo.rift) | [source](modulo.metl) |
| random | Multiply the state by 48,271. Add the index and reduce modulo 2,147,483,647. | [source](random.rift) | [source](random.metl) |
| threshold | Subtract 5,003 at or above that threshold. Otherwise add the index modulo 17. | [source](threshold.rift) | [source](threshold.metl) |
| bitmix | Combine the state and `701 * i + 37` with XOR. | [source](bitmix.rift) | [source](bitmix.metl) |
| branch | Subtract the index if the state is at least the index. Otherwise add it. | [source](branch.rift) | [source](branch.metl) |
| lookup | Read a 16-entry table at index `(state XOR i) & 15`. | [source](lookup.rift) | [source](lookup.metl) |

## Results

At 1,280 iterations, Metal had a lower median elapsed time on all six programs.
At 100,000 iterations, Rift had a lower median on all six.
At ten million iterations, Rift finished first in all 192 pairs in each session.
See the [full tables](../../../docs/scorecard.md#rift-aot-and-metal-on-arm64).

These results apply to the six programs on one shared machine.
Each row measures fresh processes. A zero count includes parsing, printing and exit.
The timer also includes the Python parent's launch and output collection.
The test excludes compilation. It does not measure the default Rift bundle,
`rift run`, long-running services, or Metal's Language Index.
The first three loops use constant divisors. The others use bitwise operations,
comparisons and a small lookup table.

The largest difference occurred in the table lookup. In the recorded default
executables, both loops check the index before each load. Rift with GCC keeps
the state and index in registers. Metal also writes intermediate values to
the stack and issues two synchronization instructions (`dsb sy` and `isb`)
before the load. The timings include all these differences. They do not
isolate the cost of any one instruction.

## Rift startup with static linking

The [startup test](linking.csv) pairs dynamic and static Rift builds directly.
Each program runs at zero and 1,280 iterations. Each input has 32 measured
pairs. The zero case still parses the argument and prints the result.
The timer covers the complete process. See the [startup table](../../../docs/scorecard.md#rift-startup-with-static-linking).

On a Linux host with static libraries, build both variants from the repository root.

```sh
rift build bench/lang/metal/modulo.rift --aot-c -o dynamic-modulo
rift build bench/lang/metal/modulo.rift --aot-c --static -o static-modulo
```

The recorded run used these flags for each program with a GCC 12.2 wrapper
in the ARM64 Linux container. The wrapper added `-ldl` for the Linux target.
The [hashes](linking.sha256) identify both builds of each program.
The static executable contains the
library code, so it takes more space. The script below reproduces the test
by passing the equivalent flags to GCC on the emitted C.

## Reproduce

Use an ARM64 host with a native ARM64 Docker engine, Linux AMD64 build support,
Clang with an AArch64 target, Git, Cargo and Python 3.10 or later.
Run from the Rift repository root.

```sh
sh bench/lang/metal/run.sh
```

The script creates a fresh directory under `target`. It fetches
[Metal revision b7521ab](https://github.com/ParkerrDev/metal-lang/tree/b7521ab056ede72207ef7fc7a0468c8b483d1cd7)
and builds its cross-compiler in an AMD64 Linux container with Z3 4.15.4.
It uses the Metal compiler's checked ARM64 target. Rift emits C99.
The timed programs run in a separate native ARM64 container.
The script takes no measurements during the AMD64 build.

The recorded machine used an Apple M3 Ultra, Docker Desktop, Linux 6.12.54-linuxkit,
and GCC 12.2.0. The recorded Rift release build used the working tree based on
`80185ab`. The [default hashes](default.sha256) and [static hashes](static.sha256)
identify the emitted C and each executable. Package versions can change on a rebuild.

The [runner](measure.py) copies the programs into the VM before timing.
It pins its process and the child processes to the same virtual CPU.
The host can schedule other work during a run.
The default session uses GCC with `-O3 -std=c99` and normal dynamic linking.
The second session adds `-static` for Rift. Metal uses identical static executables
in both sessions. Compare languages within a session. The two sessions ran at
different times.

Before timing, the runner checks both languages at 11 additional counts per
program. These include odd counts and values near the table size.
Each measured program and count has one warmup per language and 32 measured pairs.
The runner shuffles the cases with a fixed seed. It reverses the launch order
for the second pair of each block. Each language runs first 16 times.
Every process must exit successfully and match the Python reference output.
The runner keeps every sample. The tables show the median time for each
language and the ratio of the two medians.

Read the saved [default samples](default.csv) and [static samples](static.csv)
without compiling the programs.

```sh
python3 -B bench/lang/metal/measure.py bench/lang/metal/default.csv
python3 -B bench/lang/metal/measure.py bench/lang/metal/static.csv
python3 -B bench/lang/metal/measure.py --linking bench/lang/metal/linking.csv
python3 -B bench/lang/scorecard.py --check
```
