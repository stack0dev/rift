# microgpt in Rift

A complete, zero-dependency character-level GPT trained from scratch in pure Rift, following Andrej Karpathy's `microgpt` architecture (`n_embd = 16`, `n_head = 4`, `n_layer = 1`, `block_size = 16`, RMSNorm, causal multi-head self-attention with KV cache, ReLU MLP, Adam with linear LR decay, and temperature sampling).

## Run

```sh
# Check types, lints, and run the built-in finite-difference gradient check:
rift check examples/microgpt/microgpt.rift

# Train 1,000 steps on the built-in 200-name dataset and sample 20 new names:
rift run examples/microgpt/microgpt.rift

# Train on an external newline-separated dataset (e.g. Karpathy's names.txt) for N steps:
rift run examples/microgpt/microgpt.rift -- /path/to/names.txt 2000

# Compile to a standalone C99 binary:
rift build --aot-c examples/microgpt/microgpt.rift -o microgpt
./microgpt
```

## Verified gradient check & parity

`rift check` executes `gradient_check_passes()` automatically, verifying analytical backpropagation against central finite differences across `wte`, `wq`, `wk`, `wo`, `fc1`, `fc2`, and `lm_head` (`max_err < 1e-5`).

Using the same SplitMix64 seed (`42`), dataset, and hyperparameters (4,192 parameters, 1,000 steps), Rift JIT, Rift `--aot-c`, reference Python 3, and reference C (`cc -O3`) produce identical step-by-step losses (`3.2854` -> `2.7422`).

### Measured timings (Apple Silicon Mac Studio, 1,000 steps, 4,192 params)

| Runtime | 1,000 steps | Speedup vs Python 3 |
|---|---:|---:|
| Python 3 (analytical backprop) | 8,871 ms | 1.0x |
| Rift (`rift run`, arm64 `typed` JIT) | 120 ms | 74x |
| Rift (`rift build --aot-c`) | 127 ms | 70x |
| Reference C (`cc -O3`) | 14 ms | 634x |
