# change-route-cost

Kind: change an interface with many callers. Domain: routing in a road network (shortest path). Difficulty: medium. Four files; the road's `minutes`, the route's `minutes` and `shortestRoute` are used in about 25 places.

The change: a road's cost goes from a number of minutes to a `Cost` (minutes and toll), a route carries a `Cost`, and `shortestRoute`, `itinerary`, `detour` and `describeTrip` gain a `Preference` parameter ("fastest" or "cheapest", each with the other measure as tie-break).

Places a careless change gets wrong:

- `parseNetwork` adds a two-way road as two roads. If both get the same `Cost` object, `slowRoad` on one direction slows both. The check slows Ashby to Birch and prints both directions, and does the same for two roads added by hand with one shared `Cost` value. The solution copies the cost in `addRoad`.
- `itinerary` and `detour` must pass the preference on to `shortestRoute`; `reachableWithin` and `nearest` must keep using the fastest route.
- The tie-break: with "cheapest", several toll-free routes exist between many pairs and the one with the fewest minutes must win. The search has to compare (toll, minutes) pairs, not toll alone.
- `slowRoad` must not scale the toll.
- The line pattern must refuse `toll` without a number, a negative or fractional toll, another word in place of `toll`, and extra words.

Which route is returned when two routes are equal in both minutes and toll is not specified. The oracle's networks were checked by enumerating every simple path between every pair: no pair has two best routes equal in both measures, under either preference, before or after the road works.

The search is a simple quadratic Dijkstra; the networks have 10 places.
