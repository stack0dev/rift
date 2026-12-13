import json
from pathlib import Path
import sys

count = total = 0
for line in Path(sys.argv[1]).read_text(encoding="utf-8").splitlines():
    total += json.loads(line)["id"]
    count += 1
print(count, total)
