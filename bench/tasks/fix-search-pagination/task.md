Users of the search page report three problems with paging.

- A search with exactly 40 results at 10 per page shows "Page 1 of 5", and page 5 is empty.
- On the last page of a search with 45 results the summary reads "41-50 of 45".
- The row of page links gets shorter near the end: with 20 pages and 5 links, page 20 shows only the links 18, 19 and 20 instead of five links.

The paging rules are in the comment at the top of `paginate.ts`. Make the functions in that file follow them in every case. Keep the exported names, their parameters and results, and the rendered text format as they are. You can run a sample with `node --experimental-strip-types --no-warnings main.ts`.

In Rift: the file is `paginate.rift`, names are in lower_snake_case (`countPages` is `count_pages`), a function that raises an error in TypeScript returns `Err`, and the sample runs with `rift run . --entry main.main`.
