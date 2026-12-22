export type Update = {
  id: number
  version: number
  score: number
  group: number
  deleted: boolean
}

export function merge(shards: Update[][], limit: number, quota: number): number[] {
  if (limit < 1 || quota < 1) return []
  const latest = new Map<number, Update>()
  for (const shard of shards) {
    for (const row of shard) {
      const old = latest.get(row.id)
      if (!old || row.version > old.version || (row.version === old.version &&
        (row.deleted || (!old.deleted && (row.score > old.score ||
          (row.score === old.score && row.group < old.group)))))) {
        latest.set(row.id, row)
      }
    }
  }
  const totals = new Map<number, number>()
  const found: number[] = []
  const rows = Array.from(latest.values()).sort((a, b) => b.score - a.score || a.id - b.id)
  for (const row of rows) {
    if (row.deleted) continue
    const count = totals.get(row.group) ?? 0
    if (count >= quota) continue
    found.push(row.id)
    if (found.length === limit) break
    totals.set(row.group, count + 1)
  }
  return found
}
