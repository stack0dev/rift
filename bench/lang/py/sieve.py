n = 5000000
composite = []
i = 0
while i <= n:
    composite.append(False)
    i += 1
count = 0
p = 2
while p <= n:
    if not composite[p]:
        count += 1
        m = p * p
        while m <= n:
            composite[m] = True
            m += p
    p += 1
print(count)
