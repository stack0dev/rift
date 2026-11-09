parts = []
for i in range(1000000):
    parts.append("line " + str(i) + ";")
text = "".join(parts)
found = 0
for j in range(1000):
    if ("line " + str(j * 997) + ";") in text:
        found += 1
upper = text[:1000].upper()
print(len(text), found, upper[:6])
