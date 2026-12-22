# Merge search results after a partial reindex

Implement `merge(shards, limit, quota)` in `ranking`. Keep the public types.
Return document IDs. Do not change the inputs.

Each shard contains unsorted updates from one search index. Several shards can
contain updates for the same document. All fields are integers except `deleted`.
All integers fit exactly in both languages. Scores can be negative.

1. For each ID, use the highest version across all shards. At that version,
   any deletion removes the document. Otherwise take the highest score.
   If scores tie, use the lowest group number.
2. Sort the surviving documents by descending score. Break ties by ascending ID.
3. Keep the first `quota` documents from each group in this order.
   Return at most `limit` IDs. Return an empty list for either bound below one.

An older deletion has no effect on a newer update. A new score can be lower
than an old score. A group can change between versions. Empty shards are valid.
Support 100,000 updates. Avoid a full scan of all updates for each ID.

For example, if document 3 and document 1 both score 8 in group 2,
document 1 wins a quota of one. A document in another group can still follow.
