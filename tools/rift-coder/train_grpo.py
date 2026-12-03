"""GRPO / RLVR trainer for rift-coder using live `rift check` + `rift run` + `rift stops` rewards.

Starts from an SFT LoRA adapter on MLX, generates G rollouts per task in
`RLVR_TRAIN_TASKS`, grades all G rollouts in parallel with the live Rift binary,
computes group-relative advantages A_i = (r_i - mean) / (std + eps), and updates
LoRA weights with a clipped GRPO surrogate + KL penalty against the frozen SFT policy.
"""

from __future__ import annotations

import argparse
import concurrent.futures
import json
import random
import shutil
import sys
import time
from pathlib import Path

import mlx.core as mx
import mlx.nn as nn
import mlx.optimizers as optim
from mlx.utils import tree_flatten, tree_unflatten
from mlx_lm import generate, load
from mlx_lm.sample_utils import make_sampler
from mlx_lm.tuner.utils import load_adapters

sys.path.insert(0, str(Path(__file__).resolve().parent))
from tasks_bank import RLVR_TRAIN_TASKS
from verifier import SYSTEM_PROMPT, verify_rift


def snapshot_trainable(model) -> dict[str, mx.array]:
    """Deep-copies current trainable LoRA parameters in RAM."""
    return {k: mx.array(v) for k, v in tree_flatten(model.trainable_parameters())}


def restore_trainable(model, snap: dict[str, mx.array]) -> None:
    model.update(tree_unflatten(list(snap.items())))
    mx.eval(model.parameters())


def completion_logprobs(model, prompt_ids: list[int], comp_ids: list[int]) -> mx.array:
    """Computes per-token log p(comp_ids[t] | prompt_ids, comp_ids[:t]) -> shape [len(comp_ids)]."""
    full = mx.array([prompt_ids + comp_ids], dtype=mx.int32)
    logits = model(full)[0].astype(mx.float32)  # [seq_len, vocab]
    p_len = len(prompt_ids)
    c_len = len(comp_ids)
    # Position p_len - 1 predicts comp_ids[0], ..., p_len + c_len - 2 predicts comp_ids[-1]
    pred_logits = logits[p_len - 1 : p_len - 1 + c_len, :]
    log_probs = pred_logits - mx.logsumexp(pred_logits, axis=-1, keepdims=True)
    targets = mx.array(comp_ids, dtype=mx.int32)[:, None]
    chosen = mx.take_along_axis(log_probs, targets, axis=-1)[:, 0]
    return chosen


def save_adapter(model, src_adapter_dir: Path, dst_adapter_dir: Path) -> None:
    dst_adapter_dir.mkdir(parents=True, exist_ok=True)
    cfg_src = src_adapter_dir / "adapter_config.json"
    if cfg_src.exists():
        shutil.copy2(cfg_src, dst_adapter_dir / "adapter_config.json")
    weights = dict(tree_flatten(model.trainable_parameters()))
    mx.save_safetensors(str(dst_adapter_dir / "adapters.safetensors"), weights)


def main() -> None:
    parser = argparse.ArgumentParser()
    parser.add_argument("--model", default="mlx-community/Qwen2.5-Coder-7B-Instruct-4bit")
    parser.add_argument("--sft-adapter", type=Path, required=True)
    parser.add_argument("--out-adapter", type=Path, required=True)
    parser.add_argument("--steps", type=int, default=48, help="Number of GRPO prompt steps")
    parser.add_argument("--group-size", type=int, default=6, help="Rollouts per prompt (G)")
    parser.add_argument("--max-tokens", type=int, default=512)
    parser.add_argument("--temp", type=float, default=0.8)
    parser.add_argument("--lr", type=float, default=4e-6)
    parser.add_argument("--kl-beta", type=float, default=0.06)
    parser.add_argument("--clip-eps", type=float, default=0.2)
    parser.add_argument(
        "--min-pass-reward",
        type=float,
        default=0.40,
        help="Only update on groups where at least one rollout reaches this verifier reward",
    )
    parser.add_argument("--seed", type=int, default=42)
    args = parser.parse_args()

    rng = random.Random(args.seed)
    mx.random.seed(args.seed)

    print(f"Loading base model {args.model} + SFT adapter {args.sft_adapter}...")
    model, tokenizer = load(args.model)
    tokenizer.add_eos_token("<|im_end|>")
    model.freeze()
    load_adapters(model, str(args.sft_adapter))
    mx.eval(model.parameters())

    n_trainable = sum(v.size for _, v in tree_flatten(model.trainable_parameters()))
    print(f"Trainable LoRA params: {n_trainable:,}")

    # Keep frozen SFT reference weights in RAM (~60 MB) for exact KL regularization
    ref_snap = snapshot_trainable(model)
    optimizer = optim.AdamW(learning_rate=args.lr, weight_decay=0.01)

    tasks = list(RLVR_TRAIN_TASKS)
    history = []
    running_r = 0.0
    running_check = 0
    running_pass = 0
    total_rollouts = 0
    updated_steps = 0
    t_start = time.monotonic()

    def single_loss_fn(model, p_ids: list[int], c_ids: list[int], old_lp: mx.array, ref_lp: mx.array, adv: float):
        cur_lp = completion_logprobs(model, p_ids, c_ids)
        log_ratio = cur_lp - old_lp
        ratio = mx.exp(mx.clip(log_ratio, -10.0, 10.0))
        adv_arr = mx.array(adv, dtype=mx.float32)
        surr1 = ratio * adv_arr
        surr2 = mx.clip(ratio, 1.0 - args.clip_eps, 1.0 + args.clip_eps) * adv_arr
        pg_loss = -mx.mean(mx.minimum(surr1, surr2))
        # Schulman k3 unbiased KL estimator: exp(ref - cur) - (ref - cur) - 1
        diff = mx.clip(ref_lp - cur_lp, -10.0, 10.0)
        kl = mx.mean(mx.exp(diff) - diff - 1.0)
        return pg_loss + args.kl_beta * kl, kl

    loss_and_grad = nn.value_and_grad(model, single_loss_fn)
    sampler = make_sampler(temp=args.temp, top_p=0.95)

    for step in range(1, args.steps + 1):
        if (step - 1) % len(tasks) == 0:
            rng.shuffle(tasks)
        task = tasks[(step - 1) % len(tasks)]

        messages = [
            {"role": "system", "content": SYSTEM_PROMPT},
            {"role": "user", "content": task.prompt},
        ]
        prompt_text = tokenizer.apply_chat_template(
            messages, tokenize=False, add_generation_prompt=True
        )
        prompt_ids = tokenizer.encode(prompt_text)

        # 1. Sample G rollouts from current policy
        rollout_texts: list[str] = []
        for _ in range(args.group_size):
            txt = generate(
                model,
                tokenizer,
                prompt=prompt_text,
                max_tokens=args.max_tokens,
                sampler=sampler,
                verbose=False,
            )
            rollout_texts.append(txt)

        # 2. Grade all G rollouts in parallel with the live Rift binary
        with concurrent.futures.ThreadPoolExecutor(max_workers=args.group_size) as ex:
            vrs = list(
                ex.map(
                    lambda txt: verify_rift(
                        txt, module_name=task.module_name, harness_code=task.harness
                    ),
                    rollout_texts,
                )
            )

        rewards = [v.reward for v in vrs]
        mean_r = sum(rewards) / len(rewards)
        var_r = sum((r - mean_r) ** 2 for r in rewards) / len(rewards)
        std_r = var_r**0.5

        running_r += sum(rewards)
        running_check += sum(1 for v in vrs if v.check_ok)
        running_pass += sum(1 for v in vrs if v.run_ok)
        total_rollouts += len(vrs)

        # Skip gradient update if all G rollouts got identical reward (zero variance) OR
        # if none of the G rollouts even passed `rift check` (prevents reward hacking on failures).
        max_r = max(rewards)
        if std_r < 1e-4 or max_r < args.min_pass_reward:
            reason = "zero-var skip" if std_r < 1e-4 else "no-pass skip"
            print(
                f"[GRPO {step:02d}/{args.steps}] {task.id:<26} "
                f"rewards={[round(r, 2) for r in rewards]} mean={mean_r:.2f} ({reason})"
            )
            history.append({"step": step, "task": task.id, "rewards": rewards, "updated": False})
            continue

        # Dr. GRPO stabilized advantage: floor std at 0.25 so narrow spreads don't explode steps
        advs = [(r - mean_r) / max(std_r, 0.25) for r in rewards]
        eos_ids = tokenizer.encode("<|im_end|>", add_special_tokens=False)
        comp_token_lists: list[list[int]] = []
        for t in rollout_texts:
            c_ids = tokenizer.encode(t, add_special_tokens=False)
            # If the completion stopped naturally before hitting max_tokens, reinforce EOS too
            if eos_ids and 0 < len(c_ids) < args.max_tokens:
                c_ids = c_ids + eos_ids
            comp_token_lists.append(c_ids)

        # Keep non-empty completions
        valid_indices = [i for i, c in enumerate(comp_token_lists) if len(c) > 0]
        if not valid_indices:
            continue

        # 3. Compute old_logps under current policy, and ref_logps under frozen SFT policy
        cur_snap = snapshot_trainable(model)
        old_lps = []
        for i in valid_indices:
            lp = mx.stop_gradient(completion_logprobs(model, prompt_ids, comp_token_lists[i]))
            mx.eval(lp)
            old_lps.append(lp)

        restore_trainable(model, ref_snap)
        ref_lps = []
        for i in valid_indices:
            lp = mx.stop_gradient(completion_logprobs(model, prompt_ids, comp_token_lists[i]))
            mx.eval(lp)
            ref_lps.append(lp)
        restore_trainable(model, cur_snap)

        batch_items = [
            (prompt_ids, comp_token_lists[idx], old_lps[j], ref_lps[j], advs[idx])
            for j, idx in enumerate(valid_indices)
        ]

        # 4. GRPO policy gradient update on LoRA parameters (accumulated 1 rollout at a time
        #    so every Metal GPU command buffer stays small and fast)
        acc_grads: dict[str, mx.array] | None = None
        loss_sum = 0.0
        kl_sum = 0.0
        inv_g = 1.0 / float(len(batch_items))
        for p_ids, c_ids, old_lp, ref_lp, adv in batch_items:
            (lv, kv), g_one = loss_and_grad(model, p_ids, c_ids, old_lp, ref_lp, adv)
            flat_one = tree_flatten(g_one)
            if acc_grads is None:
                acc_grads = {k: g * inv_g for k, g in flat_one}
            else:
                for k, g in flat_one:
                    acc_grads[k] = acc_grads[k] + g * inv_g
            mx.eval(lv, kv, list(acc_grads.values()))
            loss_sum += float(lv) * inv_g
            kl_sum += float(kv) * inv_g

        assert acc_grads is not None
        flat_grads = list(acc_grads.items())
        grad_norm = mx.sqrt(sum(mx.sum(g * g) for _, g in flat_grads))
        scale = mx.minimum(mx.array(1.0), 1.0 / (grad_norm + 1e-6))
        clipped_grads = tree_unflatten([(k, g * scale) for k, g in flat_grads])
        optimizer.update(model, clipped_grads)
        mx.eval(model.parameters(), optimizer.state, grad_norm)
        updated_steps += 1
        loss_val = loss_sum
        kl_val = kl_sum

        print(
            f"[GRPO {step:02d}/{args.steps}] {task.id:<26} "
            f"rewards={[round(r, 2) for r in rewards]} mean={mean_r:.2f} "
            f"loss={float(loss_val):.4f} kl={float(kl_val):.4f} "
            f"cum_pass={100.0 * running_pass / total_rollouts:.1f}%"
        )
        history.append(
            {
                "step": step,
                "task": task.id,
                "rewards": rewards,
                "mean_r": round(mean_r, 4),
                "loss": round(float(loss_val), 5),
                "kl": round(float(kl_val), 5),
                "updated": True,
            }
        )

        if step % 6 == 0 or step == args.steps:
            save_adapter(model, args.sft_adapter, args.out_adapter)

    save_adapter(model, args.sft_adapter, args.out_adapter)
    summary = {
        "steps": args.steps,
        "updated_steps": updated_steps,
        "total_rollouts": total_rollouts,
        "mean_reward": round(running_r / max(1, total_rollouts), 4),
        "check_pass_pct": round(100.0 * running_check / max(1, total_rollouts), 1),
        "test_pass_pct": round(100.0 * running_pass / max(1, total_rollouts), 1),
        "elapsed_s": round(time.monotonic() - t_start, 1),
        "history": history,
    }
    (args.out_adapter / "grpo_log.json").write_text(json.dumps(summary, indent=2), encoding="utf-8")
    print(
        f"\nGRPO complete in {summary['elapsed_s']}s: "
        f"updated={updated_steps}/{args.steps}, "
        f"rollout check={summary['check_pass_pct']}%, "
        f"rollout pass={summary['test_pass_pct']}%, "
        f"saved to {args.out_adapter}"
    )


if __name__ == "__main__":
    main()
