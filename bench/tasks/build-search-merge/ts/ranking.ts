export type Update = {
  id: number
  version: number
  score: number
  group: number
  deleted: boolean
}

export function merge(shards: Update[][], limit: number, quota: number): number[] {
  return []
}
