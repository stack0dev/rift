"""Compare the same SGD training task on two Apple GPU backends."""

import argparse
import json
import os
from pathlib import Path
import statistics
import subprocess
import time

import torch


def fit(data, steps, rate, size):
    x, labels, *initial = [t.to("mps", copy=True) for t in data]
    a, b, c = [w.requires_grad_() for w in initial]

    batches = [(x, labels)] if size == len(x) else list(
        zip(x.split(size), labels.split(size), strict=True)
    )

    def predict(inputs):
        return torch.tanh(torch.tanh(inputs @ a) @ b) @ c

    for i in range(steps):
        inputs, targets = batches[i % len(batches)]
        loss = torch.nn.functional.mse_loss(predict(inputs), targets)
        loss.backward()
        with torch.no_grad():
            for w in (a, b, c):
                w.add_(w.grad, alpha=-rate)
                w.grad = None
    # Return the weights, final loss and gradients, as the Rift call does.
    inputs, targets = batches[-1]
    final_loss = torch.nn.functional.mse_loss(predict(inputs), targets)
    final_loss.backward()
    for w in (a, b, c):
        w.detach().cpu()
        w.grad.cpu()
    final_loss.detach().cpu()
    torch.mps.synchronize()
    return x, a.detach(), b.detach(), c.detach()


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--steps", type=int, default=128)
    parser.add_argument("--rate", type=float, default=0.1)
    parser.add_argument("--batch-size", type=int, default=2048)
    args = parser.parse_args()
    size = args.batch_size
    if size <= 0 or 2048 % size:
        parser.error("batch size must divide 2048")
    steps, rate = args.steps, args.rate
    if steps < 1 or steps % (2048 // size):
        parser.error("steps must cover one or more whole epochs")
    if not torch.backends.mps.is_available():
        raise SystemExit("PyTorch MPS is unavailable")
    root = Path(__file__).resolve().parents[3]
    library = root / "target/rift-ml"
    text = subprocess.check_output(
        [os.environ.get("RIFT", "rift"), "run", "--entry", "benchmark.compare",
         "packages/rift-ml/ml.rift", "packages/rift-ml-metal", "--", str(steps), str(rate), str(size)],
        cwd=root, env={**os.environ, "DYLD_LIBRARY_PATH": str(library)}, text=True,
    )
    rows = [json.loads(line) for line in text.splitlines()]
    shapes = [(2048, 5), (2048, 2), (5, 128), (128, 64), (64, 2)]
    data = [torch.tensor(row, dtype=torch.float32).reshape(shape)
            for row, shape in zip(rows[:5], shapes, strict=True)]
    rift = rows[6:-1]
    expected = torch.tensor(rows[-1], dtype=torch.float32).reshape(2048, 2)
    if len(rift) != 7:
        raise ValueError("Missing Rift timing data")
    samples = []
    for _ in range(8):
        start = time.perf_counter()
        x, a, b, c = fit(data, steps, rate, size)
        samples.append((time.perf_counter() - start) * 1000)
    # Evaluate the final weights on all examples outside the timed region.
    result = torch.tanh(torch.tanh(x @ a) @ b) @ c
    rmse = (result.cpu() - expected).square().mean().sqrt().item()
    print(f"{steps} steps at {rate}, batch size {size}. Prediction RMSE {rmse:.3g}")
    print(f"Rift Metal first {rows[5]} ms, warm median {statistics.median(rift):.1f} ms")
    print(f"PyTorch {torch.__version__} eager MPS first {samples[0]:.1f} ms, "
          f"warm median {statistics.median(samples[1:]):.1f} ms")
    if not rmse < 0.001:
        raise ValueError(f"Prediction RMSE {rmse} exceeds tolerance")


if __name__ == "__main__":
    main()
