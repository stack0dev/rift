"""Regenerate expected.txt independently of either reference solution."""
from collections import Counter, defaultdict


def rank(seed):
    size, groups = (1000, 100) if seed == 44 else (seed, seed % 9)
    state = seed + 1
    updates = defaultdict(list)
    for _ in range(size * groups):
        state = state * 48271 % 2147483647
        updates[state % (size * 5 + 1)].append(
            (state // 7 % 3, state % 11 == 0, state // 47 % 11 - 5, -(state // 13 % 7)))
    rows = []
    for doc, versions in updates.items():
        _, deleted, score, group = max(versions)
        if not deleted:
            rows.append((-score, doc, -group))
    counts = Counter()
    for _, doc, group in sorted(rows):
        counts[group] += 1
        if counts[group] <= seed % 5 - 1:
            yield str(doc)


for trial in range(45):
    print(f"{trial}=" + ",".join(list(rank(trial))[:max(0, trial % 17 - 1)]))
