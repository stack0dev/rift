# Rift ML on Apple GPUs

Use `metal.train` with the [rift-ml](../rift-ml/README.md) tape. This optional
backend needs macOS, a Metal GPU, and the Apple SDK. The CPU package has no
dependency on it. The examples were tested on an Apple M3 Ultra.

## Build and check

Run from the repository root. Put the current Rift CLI on the search path or
set `RIFT` to its executable path. The check script builds the native bridge.

```sh
cargo build --release
export RIFT="$PWD/target/release/rift"
sh packages/rift-ml-metal/test.sh
```

The script compares CPU and GPU loss, gradients and updates. It checks a
shared intermediate, an unused branch, invalid inputs, and the final weights
after several updates. It switches mini-batches across command buffers.
It checks fresh data and a changed learning rate on repeated calls.
It trains four models concurrently to check that each keeps its own weights.
It runs the check with the JIT, record and replay,
and the C backend. It also trains and evaluates the bank shot model.

## Use the same tape on the GPU

Save this code as `fit.rift` in the repository root.

```rift
module fit

import ml
import metal

function main() -> Result<Unit, Text> effects { io, ffi } {
  var t = ml.tape()
  const x = ml.constant(inout t, array_of_rows([[2.0]]))
  const target = ml.constant(inout t, array_of_rows([[4.0]]))
  const w = ml.variable(inout t, array_of_rows([[0.0]]))
  const predicted = ml.matmul(inout t, x, w)
  const loss = ml.mse(inout t, predicted, target)
  const run = metal.train(t, loss, 5, 0.0625)?
  const weight = metal.need<Array>(metal.weight(run, w))?
  print(run.device + " " + text_of_array(weight))
  return Ok(())
}
```

```sh
sh packages/rift-ml-metal/build.sh
export DYLD_LIBRARY_PATH="$PWD/target/rift-ml"
export LIBRARY_PATH="$PWD/target/rift-ml"
"$RIFT" run --entry fit.main packages/rift-ml/ml.rift packages/rift-ml-metal/metal.rift fit.rift
```

The weight reaches 1.9375. Pass zero steps to evaluate derivatives without
updating weights. The function returns the loss, weights and gradients at
the final parameters. `weight` and `gradient` return `None` for constants
and nodes outside the loss graph.

## Train on mini-batches

Use `metal.train_batches` to change inputs between updates. A stream supplies
one array per batch for an input that you created with `ml.constant`. Each
array must match the shape of that input. All streams must have the same
positive number of batches. Constants without a stream keep their values.

In the example above, replace the line that calls `metal.train` with these
lines. The two streams supply the pairs (2, 4) and (1, 2).

```rift
  const inputs = metal.Stream {
    id: x, batches: [array_of_rows([[2.0]]), array_of_rows([[1.0]])]
  }
  const labels = metal.Stream {
    id: target, batches: [array_of_rows([[4.0]]), array_of_rows([[2.0]])]
  }
  const run = metal.train_batches(t, loss, [inputs, labels], 5, 0.0625)?
```

One epoch processes each batch once in list order. Five epochs here give
ten updates. The returned loss and gradients use the last batch at the final
weights. Zero epochs evaluates the first batch at the initial weights.
The [bank shot example](bank/train.rift) splits a matrix into equal batches.

## Execution and limits

- The ordinary Rift tape evaluates the first forward pass on the CPU.
  The bridge sends the operations and input values that reach the loss to
  Apple MPSGraph. MPSGraph generates the derivatives.
- The bridge converts nonempty vectors and matrices to float32. It rejects
  nonfinite inputs and outputs. The original CPU tape stays in float64.
- Each step applies stochastic gradient descent with one learning rate.
  Each variable receives its update from the same set of old weights.
  The CPU can prepare the next 16 updates while the GPU runs the previous 16.
  All batches must fit in memory together. The GPU keeps intermediate weights.
- Rift sends the graph as JSON and the inputs as little-endian float32 bytes.
  The reply carries the weights and gradients as Base64 strings of float32 bytes.
- The process keeps one idle graph. Reuse requires matching operations,
  input shapes, batch counts, layout and learning rate. Each call loads fresh
  inputs and weights. Concurrent calls use separate graphs.
- Setup can dominate a first call. The native call runs to completion before
  Rift can check a run deadline again.
- A replay uses the recorded FFI results. A live GPU run can differ from a
  CPU run or another GPU backend due to floating-point precision and
  operation order. Check predictions for the intended training duration.

## Bank shot

```sh
"$RIFT" run --entry evaluate.validate packages/rift-ml/ml.rift packages/rift-ml-metal
"$RIFT" run --entry evaluate.main packages/rift-ml/ml.rift packages/rift-ml-metal
node packages/rift-ml-metal/bank/build.mjs
```

Open `target/rift-ml/preview/bank.html`. It contains the model, a WebAssembly
predictor compiled from Rift, and a separate simulator. It works offline.
Rift packs both sets of weights with `bytes_pack_f32_le` and reads them in
WebAssembly with `bytes_unpack_f32_le`.
Select **Show all 1,408 predicted stops** to see the choices. Move the ring.
The planner picks the prediction closest to the ring. Take the shot to
compare the prediction with the actual stop.

### Update the website

Run these commands from the repository root on a Mac with Metal.

```sh
RIFT=target/release/rift node packages/rift-ml-metal/bank/build.mjs --site
(cd site && bun test tests/ml.test.ts)
```

The build trains a new model. It writes the browser files, the CPU package
and the training example to `site/public/wasm/rift-ml/`. It writes the scores, missed shots
and untrained hits to `site/lib/bank-results.json`. The homepage reads only
the results. The test runs all 512 trials through the WebAssembly module
and compares them with the native results.

### Test method

This is a supervised motion experiment. It uses 2,048 simulated shots and
a network with two hidden layers of 128 and 64 units. It trains for 24,000
updates at learning rate 0.05. The inputs are the starting coordinates,
the two components of travel, and a constant. The outputs are the final
coordinates. A separate planner picks the closest predicted endpoint among
128 directions and 11 travel distances. The planner cannot call the simulator.

The evaluation uses 64 new starting positions and eight targets per start.
A hit means the center of the ball stops within 5% of the table width of
the target center. The shortest shot travels 80% of the table width. Since
starts and targets lie in the central half of the table, every hit must
involve a bounce. The simulator assumes perfect reflection and no spin.

We compared four training durations on a separate validation set. At 6,000,
12,000, 18,000 and 24,000 updates, the planner hit 420, 452, 502 and 508 of
512 targets. We used the last duration for the demo.

On the M3 Ultra test run, the trained planner hit 510 of 512 targets. The untrained
network hit 11. Random selection hit 6. An exact physics solver with the same
1,408 choices hit all 512. These controls measure the cost of approximating
a known rule. They do not establish performance on a real pool table.

## Measure WebAssembly inference

Run these commands from the repository root. The first command saves the
module from before the matrix changes. The second command runs both modules
with the same weights and checks that every output has identical bits.

```sh
mkdir -p target/rift-ml
git show 32352c0:site/public/wasm/rift-ml/bank.wasm >target/rift-ml/before.wasm
node packages/rift-ml-metal/bank/bench-wasm.mjs target/rift-ml/before.wasm
```

Omit the last argument to time only the current module. The script times
one call to `bank.forecast` per starting position. Each call decodes the
weights, predicts 1,408 stops and returns the rows to JavaScript. The test
excludes loading the module, choosing a target and drawing the table.

On an Apple M3 Ultra with Node 22.19.0, the median fell from 30.73 ms to
5.74 ms over 64 starts after five warmup calls. The script alternates
which module runs first. It compares both sets of weights and reports
times for the trained model. Browser times can differ.

## Compare training times

```sh
"$RIFT" run --entry benchmark.main packages/rift-ml/ml.rift packages/rift-ml-metal
python3 packages/rift-ml-metal/bank/compare.py --steps 128 --rate 0.05
python3 packages/rift-ml-metal/bank/compare.py --steps 24000 --rate 0.05
python3 packages/rift-ml-metal/bank/compare.py --steps 128 --rate 0.05 --batch-size 128
```

The first command compares Rift CPU float64 with Metal float32. The Python
commands need PyTorch with MPS support. Both GPU implementations use the same
float32 inputs and initial weights. Each measurement includes model setup,
transfers, all updates, and final gradients. The script excludes data generation
and process startup. It reports the first call separately from the median
of seven warm calls. Rift can reuse the GPU graph on warm calls. The script
fails if the root mean squared difference between final predictions on
all 2,048 samples reaches 0.001.

The last command runs eight epochs of 16 batches each. Both implementations
visit the same rows in the same order. Each batch size must divide 2,048.
The step count must cover whole epochs.

### Apple M3 Ultra results

These are warm medians for the bank shot model at learning rate 0.05.
The last column compares the final predictions from the two GPU backends.

| Updates | Samples per update | Rift Metal | PyTorch 2.15.0 eager MPS | Prediction RMSE |
| ---: | ---: | ---: | ---: | ---: |
| 128 | 2,048 | 27.0 ms | 42.4 ms | 9.04e-8 |
| 128 | 128 | 20.0 ms | 38.4 ms | 9.51e-8 |
| 24,000 | 2,048 | 4,265 ms | 7,725 ms | 1.62e-7 |

The first call includes GPU setup. For 128 updates with 2,048 samples each,
the first call took 114 ms in Rift and 591 ms in PyTorch. These are single
observations. Times can vary with the hardware and the model.

The second Python command uses the demo settings. An earlier experiment
with `--steps 6000 --rate 0.1` exceeded the threshold on the M3 Ultra.
The error was about 0.002. The script keeps the same threshold for all runs.
