# The hash benchmark: the same program as bench/lang/rift/hash.rift. SHA-256 is written
# out with shifts, as the Rift program writes it, not taken from hashlib.
import sys

SIZE = 16777216
M = 0xFFFFFFFF

K = [1116352408, 1899447441, 3049323471, 3921009573, 961987163, 1508970993, 2453635748, 2870763221, 3624381080, 310598401, 607225278, 1426881987, 1925078388, 2162078206, 2614888103, 3248222580, 3835390401, 4022224774, 264347078, 604807628, 770255983, 1249150122, 1555081692, 1996064986, 2554220882, 2821834349, 2952996808, 3210313671, 3336571891, 3584528711, 113926993, 338241895, 666307205, 773529912, 1294757372, 1396182291, 1695183700, 1986661051, 2177026350, 2456956037, 2730485921, 2820302411, 3259730800, 3345764771, 3516065817, 3600352804, 4094571909, 275423344, 430227734, 506948616, 659060556, 883997877, 958139571, 1322822218, 1537002063, 1747873779, 1955562222, 2024104815, 2227730452, 2361852424, 2428436474, 2756734187, 3204031479, 3329325298]


def buffer():
    b = bytearray()
    for i in range(SIZE):
        b.append((i * 31 + (i >> 8)) & 255)
    return b


def fnv1a(b):
    h = 14695981039346656037
    for x in b:
        h = ((h ^ x) * 1099511628211) & 0xFFFFFFFFFFFFFFFF
    return h


def compress(w, data, at):
    for t in range(16):
        w[8 + t] = int.from_bytes(data[at + 4 * t:at + 4 * t + 4], "big")
    for t in range(16, 64):
        x = w[t - 7]
        y = w[t + 6]
        s0 = (((x >> 7) | (x << 25)) ^ ((x >> 18) | (x << 14)) ^ (x >> 3)) & M
        s1 = (((y >> 17) | (y << 15)) ^ ((y >> 19) | (y << 13)) ^ (y >> 10)) & M
        w[8 + t] = (w[t - 8] + s0 + w[t + 1] + s1) & M
    a, b, c, d, e, f, g, h = w[0:8]
    for t in range(64):
        big1 = (((e >> 6) | (e << 26)) ^ ((e >> 11) | (e << 21)) ^ ((e >> 25) | (e << 7))) & M
        choose = (e & f) ^ (~e & g)
        t1 = (h + big1 + choose + K[t] + w[8 + t]) & M
        big0 = (((a >> 2) | (a << 30)) ^ ((a >> 13) | (a << 19)) ^ ((a >> 22) | (a << 10))) & M
        majority = (a & b) ^ (a & c) ^ (b & c)
        t2 = (big0 + majority) & M
        h, g, f, e, d, c, b, a = g, f, e, (d + t1) & M, c, b, a, (t1 + t2) & M
    for i, x in enumerate((a, b, c, d, e, f, g, h)):
        w[i] = (w[i] + x) & M


def sha256(data):
    s = [1779033703, 3144134277, 1013904242, 2773480762, 1359893119, 2600822924, 528734635, 1541459225] + [0] * 64
    n = len(data)
    whole = n // 64 * 64
    for at in range(0, whole, 64):
        compress(s, data, at)
    tail = bytearray(data[whole:]) + b"\x80"
    while len(tail) % 64 != 56:
        tail.append(0)
    tail += (n * 8).to_bytes(8, "big")
    for at in range(0, len(tail), 64):
        compress(s, tail, at)
    return b"".join(x.to_bytes(4, "big") for x in s[:8])


part = sys.argv[1] if len(sys.argv) > 1 else "all"
buf = buffer()
if part == "build":
    print("build", len(buf))
if part in ("fnv", "all"):
    print("fnv %016x" % fnv1a(buf))
if part in ("sha", "all"):
    print("sha " + sha256(buf).hex())
