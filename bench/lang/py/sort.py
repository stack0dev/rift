xs = []
seed = 42
for _ in range(1000000):
    seed = seed * 48271 % 2147483647
    xs.append(seed % 1000000)
s = sorted(xs)
check = 0
for j in range(0, 1000000, 1000):
    check = (check * 31 + s[j]) % 1000000007
print(s[0], s[999999], check)
