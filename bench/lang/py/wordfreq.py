syllables = ["ka", "lo", "mi", "ne", "su", "ta", "ri", "po"]
parts = []
seed = 12345
for _ in range(1000000):
    seed = seed * 48271 % 2147483647
    parts.append(syllables[seed % 8] + syllables[(seed // 8) % 8] + syllables[(seed // 64) % 8])
text = " ".join(parts)
counts = {}
for w in text.split(" "):
    counts[w] = counts.get(w, 0) + 1
print(len(counts), max(counts.values()))
