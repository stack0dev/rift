import { parseNetwork, slowRoad } from "./network.ts";
import { detour, itinerary, nearest } from "./routing.ts";
import { describeNetwork, describeReach, describeRoute, describeTrip } from "./report.ts";

// Run: node --experimental-strip-types --no-warnings main.ts
const network = parseNetwork(`
# the valley
road Ashby Birch 20
road Birch Cedar 25
road Ashby Dover 50
road Dover Cedar 10
oneway Cedar Elm 15
road Elm Fenn 30
`);

console.log(describeNetwork(network));
console.log(describeTrip(network, "Ashby", "Cedar"));
console.log(describeTrip(network, "Elm", "Ashby"));
console.log(describeRoute(itinerary(network, ["Ashby", "Dover", "Elm"])));
console.log(`detour through Dover: ${detour(network, "Ashby", "Dover", "Cedar")} min`);
console.log(`nearest of Cedar, Dover: ${nearest(network, "Ashby", ["Dover", "Cedar"])}`);
console.log(describeReach(network, "Ashby", 45));

slowRoad(network, "Ashby", "Birch", 250);
console.log(describeTrip(network, "Ashby", "Cedar"));
console.log(describeTrip(network, "Cedar", "Ashby"));
