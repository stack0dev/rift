import { merge, type Update } from "./ranking.ts"

for (let seed = 0; seed < 45; seed++) {
  const size = seed === 44 ? 1000 : seed
  const groups = seed === 44 ? 100 : seed % 9
  let state = seed + 1
  const shards = Array.from({length: groups}, () => Array.from({length: size}, () => {
    state = (state * 48271) % 2147483647
    return Object.freeze({
      id: state % (size * 5 + 1),
      version: Math.floor(state / 7) % 3,
      score: Math.floor(state / 47) % 11 - 5,
      group: Math.floor(state / 13) % 7,
      deleted: state % 11 === 0,
    } satisfies Update)
  }))
  for (const shard of shards) Object.freeze(shard)
  Object.freeze(shards)
  const result = merge(shards, seed % 17 - 1, seed % 5 - 1)
  console.log(seed + "=" + result.join(","))
}
