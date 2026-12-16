# rift-ml

Train small models in Rift with reverse-mode automatic differentiation.
The CPU package uses Rift's built-in `F64` arrays. It has no dependencies.
The [optional Metal backend](../rift-ml-metal/README.md) trains on an Apple GPU
with the same tape and float32 arithmetic.

## Install

Run this command in a Rift project. Replace the path with the path to this package.

```sh
rift pkg add rift-ml /path/to/rift/packages/rift-ml
```

## Take one training step

The tape records operations in order. Start a new tape for each step.
Mark the weights as variables and the inputs and targets as constants.

```rift
module fit

import ml

function update(weights: Array) -> Array
example update(array_of_rows([[0.0]])) == array_of_rows([[1.0]])
{
  var t = ml.tape()
  const x = ml.constant(inout t, array_of_rows([[2.0]]))
  const y = ml.constant(inout t, array_of_rows([[4.0]]))
  const w = ml.variable(inout t, weights)
  const prediction = ml.matmul(inout t, x, w)
  const loss = ml.mse(inout t, prediction, y)
  const g = ml.backward(t, loss)
  return ml.sgd(t, g, w, 0.0625)
}
```

`backward` starts from a one-element loss. It adds the gradients from all
paths that reach the same value. Use an `Id` only with its original tape
and the gradients from that tape. The package does not check tape identity.

| Function | Behavior |
| --- | --- |
| `variable`, `constant`, `value` | Record an input with or without gradients. Read the array for an ID. |
| `matmul`, `transpose` | Multiply or transpose rank-two arrays. |
| `add`, `mul`, `scale`, `tanh` | Apply elementwise operations. Both arrays must have the same shape. |
| `mean`, `mse` | Compute a mean or mean squared error over all elements. The result has shape `[1]`. |
| `center`, `covariance` | Treat each row as a sample. Subtract column means or compute population covariance. |
| `gradient` | Return `None` for constants and values that do not affect the loss. |
| `sgd` | Subtract the gradient times the learning rate. Keep the input unchanged if it has no gradient. |
| `ema` | Update an exponential moving average. The decay is the weight of the old value. |

The tape retains intermediate arrays for one backward pass. Shape checks
run at execution time. The package differentiates the listed operations.
It does not differentiate arbitrary Rift code or support higher derivatives.

## Verify

Run these commands from the repository root.

```sh
rift check packages/rift-ml
cargo test --release --test rift_ml
```

The inline tests compare both matrix gradients with central finite differences.
They also check shared paths, a constant target, an unused branch, and weight updates.
Mean squared error and covariance each use one tape node. Tests compare their
gradients with the equivalent graphs built from primitive operations.

See the [JEPA experiments](../rift-ml-examples/README.md) for complete training runs.
