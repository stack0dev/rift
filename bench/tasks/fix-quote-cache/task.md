Two problems have been reported with shipping quotes since the quote cache went live.

- Some customers are shown the price of a different shipment. One confirmed case: a 500 g standard parcel from depot `N11` to depot `2` was quoted the price of a parcel from `N1` to `12`. Without the cache the prices are correct.
- The cache is less effective than expected. Routes that are requested all the time are being dropped from the cache while routes requested once stay in it. Operations also see entries dropped when a price is refreshed for a route that is already cached.

The rules for the cache are in the comment at the top of `quotes.ts`. Make `QuoteCache` follow them for every valid request. Do not change `computePrice`, the exported names, or the shape of the statistics. You can run a sample with `node --experimental-strip-types --no-warnings main.ts`.
