"""Compare 400 CPU updates from identical inputs. See the package README."""

import argparse
import os
import statistics
import subprocess
import tempfile
import time
from pathlib import Path

os.environ["VECLIB_MAXIMUM_THREADS"] = "1"
os.environ["OPENBLAS_NUM_THREADS"] = "1"

import numpy as np
import torch


ROOT = Path(__file__).resolve().parents[3]
RIFT = os.environ.get("RIFT", "rift")
SOURCE = ["packages/rift-ml/ml.rift", "packages/rift-ml-examples"]


def run_rift(*args, **kwargs):
    return subprocess.run([RIFT, *args], cwd=ROOT, check=True, **kwargs)


def training_data():
    # Float text preserves all bits. Keep this transfer outside every timer.
    with tempfile.TemporaryFile() as f:
        run_rift("run", "--entry", "compare.export_data", *SOURCE, stdout=f)
        f.seek(0)
        initial = np.fromstring(f.readline(), sep=",").reshape(64, 2)
        batches = np.loadtxt(f, delimiter=",").reshape(400, 3, 64, 64)
    return initial, batches


def report(name, times, actual, expected):
    if len(times) != 11 or not np.isfinite(times).all() or min(times) <= 0:
        raise ValueError(f"Invalid sample times for {name}: {times}")
    if not np.isfinite(actual).all():
        raise ValueError(f"Nonfinite weights from {name}")
    np.testing.assert_allclose(actual, expected, atol=1e-10, rtol=0.0)
    error = np.max(np.abs(actual - expected))
    print(f"{name:26} {statistics.median(times):8.2f} ms   {error:.3g}", flush=True)


def rift_result(name, output, expected=None):
    lines = output.splitlines()
    actual = np.concatenate([np.fromstring(row, sep=",") for row in lines[:4]])
    if expected is None:
        expected = actual
    report(name, list(map(float, lines[4:])), actual, expected)
    return actual


def measure(name, train, expected):
    # Warm up once, including any compilation. Each call resets model weights.
    result = np.concatenate([np.asarray(w).flatten() for w in train()])
    times = []
    for _ in range(11):
        start = time.perf_counter()
        for _ in range(5):
            train()
        times.append((time.perf_counter() - start) * 1000 / 5)
    report(name, times, result, expected)


def numpy_train(initial, batches):
    # Hand-derived gradients provide an independent check of both autodiff systems.
    w = teacher = initial
    a = b = np.eye(2)
    goal = 0.5 * np.eye(2)
    for x, left, right in batches:
        z = x @ w
        da = (z @ a - left @ teacher) / 64
        db = (z @ b - right @ teacher) / 64
        c = z - z.mean(axis=0)
        diff = c.T @ c / 64 - goal
        dz = da @ a.T + db @ b.T + c @ diff / 32
        w = w - 0.15 * (x.T @ dz)
        w *= np.sqrt(2.0) / np.linalg.norm(w)
        a = a - 0.25 * (z.T @ da)
        b = b - 0.25 * (z.T @ db)
        teacher = 0.95 * teacher + 0.05 * w
    return w, teacher, a, b


def compare_torch(initial, data, expected, compile_step):
    start = torch.from_numpy(initial)
    batches = [tuple(torch.from_numpy(x) for x in batch) for batch in data]
    eye = torch.eye(2, dtype=torch.float64)
    target = eye * 0.5
    mse = torch.nn.functional.mse_loss

    def objective(w, a, b, teacher, x, left, right):
        z = x @ w
        c = z - z.mean(dim=0)
        cov = c.T @ c / 64
        return mse(z @ a, left @ teacher) + mse(z @ b, right @ teacher) + 2 * mse(cov, target)

    def eager():
        w = start.clone().requires_grad_()
        a = eye.clone().requires_grad_()
        b = eye.clone().requires_grad_()
        teacher = start
        for batch in batches:
            objective(w, a, b, teacher, *batch).backward()
            with torch.no_grad():
                w.add_(w.grad, alpha=-0.15)
                w.mul_(2**0.5 / torch.linalg.vector_norm(w))
                a.add_(a.grad, alpha=-0.25)
                b.add_(b.grad, alpha=-0.25)
                teacher = 0.95 * teacher + 0.05 * w
                w.grad = a.grad = b.grad = None
        return w.detach(), teacher, a.detach(), b.detach()

    measure("PyTorch eager", eager, expected)
    if not compile_step:
        return

    deriv = torch.func.grad(objective, argnums=(0, 1, 2))

    @torch.compile(fullgraph=True)
    def step(w, teacher, a, b, x, left, right):
        dw, da, db = deriv(w, a, b, teacher, x, left, right)
        nw = w - 0.15 * dw
        nw = nw * (2**0.5 / torch.linalg.vector_norm(nw))
        return nw, 0.95 * teacher + 0.05 * nw, a - 0.25 * da, b - 0.25 * db

    def compiled():
        state = start, start.clone(), eye, eye.clone()
        for batch in batches:
            state = step(*state, *batch)
        return state

    measure("PyTorch compiled step", compiled, expected)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--compile", action="store_true", help="Also run torch.compile")
    args = parser.parse_args()
    torch.set_num_threads(1)
    torch.set_num_interop_threads(1)
    print(f"NumPy {np.__version__}, PyTorch {torch.__version__}")
    print("400 steps                    Median time   Max weight difference from rift run")
    jit = run_rift("run", "--native", "typed", "--entry", "compare.bench", *SOURCE,
                   capture_output=True, text=True)
    expected = rift_result("rift run", jit.stdout)
    with tempfile.TemporaryDirectory() as tmp:
        binary = Path(tmp) / "train"
        run_rift("build", "--aot-c", "--entry", "compare.bench", *SOURCE,
                 "-o", binary, stdout=subprocess.DEVNULL)
        rift_result("rift build --aot-c", subprocess.check_output([binary], text=True), expected)
    initial, data = training_data()
    measure("NumPy manual gradients", lambda: numpy_train(initial, data), expected)
    compare_torch(initial, data, expected, args.compile)


if __name__ == "__main__":
    main()
