# Rift ML examples

Run [one training step](fit.rift) on the CPU from the repository root.

```sh
rift run --entry fit.main packages/rift-ml/ml.rift packages/rift-ml-examples/fit.rift
```

The program multiplies 2 by a weight to predict 4. It prints the updated
weight, `1.0`. The initial weight is zero.

## Predict motion from one image

These two experiments use [rift-ml](../rift-ml/README.md) on the CPU.
They test a small joint-embedding predictive architecture (JEPA).
The model learns to predict features of a future observation from the current
observation and an action. The training target comes from a second encoder.

The design draws on [I-JEPA](https://arxiv.org/abs/2301.08243) and
[action-conditioned prediction in V-JEPA 2](https://arxiv.org/abs/2506.09985).
This example uses linear maps, a simulated orbit, and two possible actions.
It does not reproduce either paper.

## Run

Use these commands from the root of the repository. The programs print CSV.

```sh
rift check packages/rift-ml packages/rift-ml-examples
rift run --entry jepa.main packages/rift-ml/ml.rift packages/rift-ml-examples/jepa
rift run --entry orbit.main packages/rift-ml/ml.rift packages/rift-ml-examples/jepa
```

To run the image experiment as a standalone executable, use the C backend.

```sh
rift build --aot-c --entry orbit.main packages/rift-ml/ml.rift packages/rift-ml-examples/jepa -o orbit
./orbit
```

## Experiment 1. Noisy sensors

The first two sensors report the coordinates of a point on a unit circle.
Six more sensors report independent noise. Each action changes the angle by
one radian. The model learns a two-dimensional representation and a separate
two-by-two prediction matrix for each action.

Training uses 240 batches of 64 samples. Evaluation uses 512 other samples.
The program compares predicted features with the target encoder's features.
It reports the total target variance and the balance of the learned coordinates.
Balance is four times the determinant of the feature covariance divided by
the square of its trace. It approaches zero when the features lie on a line.

## Experiment 2. Noisy images

The model receives an 8 by 8 image of the point. It gets no position labels
during training. Each training sample has one current image and two possible
next images with fresh noise. There are 128 encoder weights and eight action
weights.

Each step sums the mean squared prediction errors for both actions. The target
encoder gets no gradient. After each update, the online encoder's squared
weight norm returns to two. The target encoder retains 95% of its old weights
and takes 5% from the online encoder.

The control model uses only this prediction loss. A second model adds twice
the mean squared difference between the feature covariance and half the
identity matrix. This term encourages each coordinate to vary and discourages
correlation. Both models start with the same weights and see the same 400
batches of 64 samples.

### Evaluation

Freeze the encoder. Fit a linear map from the two features to the true position
using 128 separate labeled images. This step measures the information in the
features. It does not update the encoder or the action matrices.

For each of 256 test paths, show the model one image. Apply a sequence of
actions to the predicted features without showing any more images. Compare
the decoded positions with the simulated positions. In a separate control,
reverse the action choices for the predictor only.

R² measures the reduction in squared position error relative to a constant
guess at the test mean. A perfect prediction scores 1. Negative values mean
the constant guess was better. These are mean scores for seeds 7, 42, and 2026.
All three runs use the same evaluation paths.

| Turns | Untrained | No covariance penalty | With penalty | With penalty, reversed actions |
| ---: | ---: | ---: | ---: | ---: |
| 1 | −0.003 | −0.055 | 0.989 | −1.831 |
| 8 | −0.345 | −0.001 | 0.983 | −0.816 |
| 16 | −0.278 | −0.002 | 0.969 | −0.617 |
| 32 | −0.379 | −0.004 | 0.922 | −0.560 |

The task has a fixed radius, a fixed turn angle, and simple noise. The scores
measure prediction on this simulator. They do not establish performance on
real video or a speed advantage over other frameworks.

## Run the model in a browser

Use Node.js to build a self-contained HTML file. Set `RIFT` to the CLI path
if the command is unavailable on your search path.

```sh
node packages/rift-ml-examples/orbit-demo/build.mjs
```

Open `target/rift-ml/preview/orbit.html` in a browser with WebAssembly support.
The builder trains the model in Rift and exports the seed 42 weights and 16 test
images. Rift compiles the predictor to WebAssembly. The browser runs it offline.
The complete evaluation table is in `target/rift-ml/preview/results.csv`.

## Compare CPU training

The optional comparison needs Python, NumPy, PyTorch, and a C compiler.
The Rift package and the browser demo do not need Python.

```sh
python3 packages/rift-ml-examples/comparison/compare.py --compile
```

Omit `--compile` on systems without `torch.compile`. To use an isolated Python
environment with the versions tested here, run the script with `uv`.

```sh
uv run --no-project --python 3.13 --with numpy==2.5.5 --with torch==2.15.0 \
  python packages/rift-ml-examples/comparison/compare.py --compile
```

Rift generates the seed 42 starting weights and 400 batches of 64 images
per view. Python reads those values from a temporary file of about 102 MB.
All implementations use 64-bit floating point. The script checks the final
encoder, target encoder, and action weights against `rift run`. The absolute
tolerance is 1e-10. NumPy uses hand-derived gradients. PyTorch uses
`backward` in eager mode and `torch.func.grad` in the compiled step.

Each implementation warms up once. The script reports the median of 11
samples. Each sample averages five runs of 400 updates. The measurement
excludes startup, compilation, data generation, and transfer. It measures
elapsed CPU training time for this small model. It does not measure GPU
throughput or performance on other models.
