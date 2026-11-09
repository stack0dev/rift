import json
items = []
for i in range(100000):
    items.append({"id": i, "name": "item " + str(i), "price": (i % 1000) / 4.0, "tags": ["a", i % 2 == 0]})
text = json.dumps(items, separators=(",", ":"))
parsed = json.loads(text)
total = 0
count = 0
for item in parsed:
    count += 1
    total += item["id"]
print(count, total)
