def make(depth):
    if depth == 0:
        return None
    return (make(depth - 1), make(depth - 1))

def check(t):
    if t is None:
        return 1
    return 1 + check(t[0]) + check(t[1])

long_lived = make(16)
total = 0
depth = 4
while depth <= 16:
    for _ in range(64):
        total += check(make(depth))
    depth += 4
print(total, check(long_lived))
