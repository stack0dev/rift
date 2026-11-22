# fix-search-pagination

Kind: fix a bug from a report. Domain: search result paging. Difficulty: easy.

Faults in `paginate.ts`:

1. `countPages` computes floor(total / size) + 1, which is one too many when total is a multiple of size (and correct otherwise, including for 0).
2. `paginate` sets `last` to offset + pageSize, which is past the end on a short last page. Rule 7's "41 of 41" form depends on `last` being right.
3. `pageLinks` clamps the end of the run but does not move the start back, so the run is shorter than `width` near the last page.

The check prints `countPages` for 12 inputs, 21 page requests (page number, first, last, flags, summary, ids in order), 24 link rows, four rendered pages, and whether 7 invalid calls are refused. A requested page past the end (rule 4) interacts with fault 1: with 40 results, page 5 must come back as page 4.
