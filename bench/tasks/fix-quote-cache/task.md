Two problems have been reported with shipping quotes since the quote cache went live.

- Some customers are shown the price of a different shipment. One confirmed case: a 500 g standard parcel from depot `N11` to depot `2` was quoted the price of a parcel from `N1` to `12`. Without the cache the prices are correct.
- The cache is less effective than expected. Routes that are requested all the time are being dropped from the cache while routes requested once stay in it. Operations also see entries dropped when a price is refreshed for a route that is already cached.

The rules for the cache are in the comment at the top of `quotes.ts`. Make `QuoteCache` follow them for every valid request. Do not change `computePrice`, the exported names, or the shape of the statistics. You can run a sample with `node --experimental-strip-types --no-warnings main.ts`.

In Rift: the file is `quotes.rift` and names are in lower_snake_case (`computePrice` is `compute_price`). `QuoteCache` is a record that `new_quote_cache` makes, and its methods are the functions `quote`, `refresh`, `has`, `entries`, `size`, and `stats`, which take the cache as their first parameter. `quote` and `refresh` return a `Quoted`, a record with the new cache in `cache` and the price in `price_cents`. A function that raises an error in TypeScript returns `Err`, and the sample runs with `rift run . --entry main.main`.
