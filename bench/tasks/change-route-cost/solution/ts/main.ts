import { parseNetwork, slowRoad } from "./network.ts";
import { detour, itinerary, nearest } from "./routing.ts";
import { describeNetwork, describeReach, describeRoute, describeTrip } from "./report.ts";

// Run: node --experimental-strip-types --no-warnings main.ts
const network = parseNetwork(`
# the valley
road Ashby Birch 20 toll 300
road Birch Cedar 25
road Ashby Dover 50
road Dover Cedar 10
oneway Cedar Elm 15 toll 150
road Elm Fenn 30
`);

console.log(describeNetwork(network));
console.log(describeTrip(network, "Ashby", "Cedar", "fastest"));
console.log(describeTrip(network, "Ashby", "Cedar", "cheapest"));
console.log(describeTrip(network, "Elm", "Ashby", "fastest"));
console.log(describeRoute(itinerary(network, ["Ashby", "Dover", "Elm"], "fastest")));
const extra = detour(network, "Ashby", "Dover", "Cedar", "fastest");
console.log(`detour through Dover: ${extra === undefined ? "impossible" : `${extra.minutes} min, ${extra.tollCents} cents`}`);
console.log(`nearest of Cedar, Dover: ${nearest(network, "Ashby", ["Dover", "Cedar"])}`);
console.log(describeReach(network, "Ashby", 45));

slowRoad(network, "Ashby", "Birch", 250);
console.log(describeTrip(network, "Ashby", "Cedar", "fastest"));
console.log(describeTrip(network, "Cedar", "Ashby", "fastest"));
