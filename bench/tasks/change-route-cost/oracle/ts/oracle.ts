import { addRoad, closeRoad, emptyNetwork, findRoad, networkStats, parseNetwork, places, slowRoad } from "./network.ts";
import type { Cost, Network } from "./network.ts";
import { detour, driveCost, itinerary, nearest, reachableWithin, shortestRoute } from "./routing.ts";
import type { Preference } from "./routing.ts";
import { describeNetwork, describeReach, describeRoute, describeTrip, formatMinutes } from "./report.ts";

const BOTH: Preference[] = ["fastest", "cheapest"];

function costText(cost: Cost | undefined): string {
  return cost === undefined ? "none" : `${cost.minutes}min/${cost.tollCents}c`;
}

// No two different routes between the same places are equal in both minutes and toll.
const TEXT = `
# the valley and the motorway
road Ashby Birch 20 toll 300
road Birch Cedar 25
road Ashby Dover 50
road Dover Cedar 11
oneway Cedar Elm 15 toll 150
road Elm Fenn 30
road Ashby Gale 7 toll 1000
road Gale Cedar 8 toll 1250
oneway Dover Elm 33
road Birch Dover 31 toll 5
road Fenn Hythe 4
oneway Hythe Ashby 90 toll 20
road Isle Jarrow 3
`;

function build(): Network {
  return parseNetwork(TEXT);
}

const network = build();
console.log(places(network).join(" "));
console.log(describeNetwork(network));
const stats = networkStats(network);
console.log(`${stats.places} ${stats.roads} ${stats.totalMinutes} ${stats.longest?.from}>${stats.longest?.to} ${costText(stats.longest?.cost)}`);
console.log(`roads: ${costText(findRoad(network, "Ashby", "Birch")?.cost)} ${costText(findRoad(network, "Birch", "Ashby")?.cost)} ` +
  `${costText(findRoad(network, "Birch", "Cedar")?.cost)} ${costText(findRoad(network, "Cedar", "Elm")?.cost)} ${costText(findRoad(network, "Elm", "Cedar")?.cost)}`);

console.log("== routes");
const pairs: Array<[string, string]> = [["Ashby", "Cedar"], ["Cedar", "Ashby"], ["Ashby", "Elm"], ["Ashby", "Fenn"], ["Elm", "Ashby"],
  ["Birch", "Elm"], ["Dover", "Ashby"], ["Gale", "Dover"], ["Hythe", "Cedar"], ["Fenn", "Birch"], ["Ashby", "Ashby"],
  ["Ashby", "Isle"], ["Isle", "Jarrow"], ["Ashby", "Nowhere"], ["Nowhere", "Ashby"], ["Cedar", "Hythe"], ["Birch", "Gale"]];
for (const [from, to] of pairs) {
  for (const prefer of BOTH) {
    const route = shortestRoute(network, from, to, prefer);
    console.log(`${prefer} ${describeTrip(network, from, to, prefer)} | ${route === undefined ? "none" : `${route.stops.length} stops ${costText(route.cost)}`}`);
  }
}

console.log("== drive cost");
for (const stops of [["Ashby", "Birch", "Cedar", "Elm"], ["Ashby", "Gale", "Cedar"], ["Elm", "Cedar"], ["Ashby"], [], ["Ashby", "Cedar"],
  ["Hythe", "Ashby", "Gale", "Ashby", "Birch", "Dover"]]) {
  console.log(`${stops.join(">") || "(empty)"}: ${costText(driveCost(network, stops))}`);
}

console.log("== itineraries and detours");
for (const visits of [["Ashby", "Dover", "Elm"], ["Ashby", "Cedar", "Ashby"], ["Birch", "Fenn", "Birch"], ["Ashby"], ["Ashby", "Isle"],
  ["Gale", "Elm", "Hythe", "Dover"], ["Dover", "Dover", "Cedar"]]) {
  for (const prefer of BOTH) {
    console.log(`${prefer} ${visits.join(",")}: ${describeRoute(itinerary(network, visits, prefer))}`);
  }
}
console.log(`empty itinerary: ${describeRoute(itinerary(network, [], "fastest"))}`);
for (const [from, via, to] of [["Ashby", "Dover", "Cedar"], ["Ashby", "Gale", "Cedar"], ["Ashby", "Birch", "Elm"], ["Ashby", "Isle", "Cedar"],
  ["Cedar", "Fenn", "Ashby"], ["Birch", "Birch", "Cedar"]]) {
  console.log(`detour ${from} via ${via} to ${to}: fastest ${costText(detour(network, from, via, to, "fastest"))}, cheapest ${costText(detour(network, from, via, to, "cheapest"))}`);
}

console.log("== reach and nearest");
for (const [from, limit] of [["Ashby", 15], ["Ashby", 45], ["Ashby", 14], ["Elm", 34], ["Isle", 1000], ["Hythe", 97], ["Hythe", 98]] as Array<[string, number]>) {
  console.log(describeReach(network, from, limit));
}
console.log(`reach pairs: ${reachableWithin(network, "Cedar", 26).map(([place, minutes]) => `${place}=${minutes}`).join(" ")}`);
console.log([
  nearest(network, "Ashby", ["Dover", "Cedar"]), nearest(network, "Ashby", ["Elm", "Dover"]), nearest(network, "Ashby", ["Isle"]),
  nearest(network, "Ashby", []), nearest(network, "Birch", ["Gale", "Dover", "Elm"]), nearest(network, "Fenn", ["Ashby", "Cedar"]),
].map((place) => place ?? "none").join(" "));

console.log("== road works");
const works = build();
console.log(`slow Ashby>Birch: ${slowRoad(works, "Ashby", "Birch", 250)}; no such road: ${slowRoad(works, "Ashby", "Elm", 250)}`);
console.log(`Ashby>Birch ${costText(findRoad(works, "Ashby", "Birch")?.cost)}, Birch>Ashby ${costText(findRoad(works, "Birch", "Ashby")?.cost)}`);
slowRoad(works, "Gale", "Cedar", 133);
slowRoad(works, "Cedar", "Gale", 50);
console.log(`Gale>Cedar ${costText(findRoad(works, "Gale", "Cedar")?.cost)}, Cedar>Gale ${costText(findRoad(works, "Cedar", "Gale")?.cost)}`);
for (const [from, to] of [["Ashby", "Cedar"], ["Cedar", "Ashby"], ["Birch", "Ashby"], ["Ashby", "Birch"]]) {
  console.log(`${describeTrip(works, from, to, "fastest")} | ${describeTrip(works, from, to, "cheapest")}`);
}
console.log(`close: ${closeRoad(works, "Birch", "Cedar")} ${closeRoad(works, "Birch", "Cedar")} ${closeRoad(works, "Nowhere", "Cedar")}`);
console.log(`${describeTrip(works, "Birch", "Cedar", "cheapest")} | ${describeTrip(works, "Cedar", "Birch", "cheapest")}`);
console.log(describeNetwork(works));
console.log(`original untouched: ${costText(findRoad(network, "Ashby", "Birch")?.cost)} ${costText(findRoad(network, "Gale", "Cedar")?.cost)}`);

console.log("== built by hand");
const hand = emptyNetwork();
const shared: Cost = { minutes: 10, tollCents: 40 };
addRoad(hand, "P", "Q", shared);
addRoad(hand, "Q", "P", shared);
addRoad(hand, "Q", "R", { minutes: 5, tollCents: 0 });
slowRoad(hand, "P", "Q", 150);
console.log(`${costText(findRoad(hand, "P", "Q")?.cost)} ${costText(findRoad(hand, "Q", "P")?.cost)} shared ${costText(shared)}`);
console.log(describeTrip(hand, "P", "R", "cheapest"));
console.log(describeRoute(undefined), "|", formatMinutes(59), "|", formatMinutes(60), "|", formatMinutes(125));
const tolls = parseNetwork("oneway A B 1 toll 5\noneway B C 1 toll 95\noneway C D 1 toll 1000\noneway D E 1 toll 0");
console.log([["A", "B"], ["A", "C"], ["A", "D"], ["A", "E"], ["D", "E"]].map(([from, to]) => describeTrip(tolls, from, to, "fastest")).join(" | "));

console.log("== invalid");
const invalid: Array<() => unknown> = [
  () => parseNetwork("road A B"),
  () => parseNetwork("road A B 0"),
  () => parseNetwork("road A B 5 toll"),
  () => parseNetwork("road A B 5 toll -1"),
  () => parseNetwork("road A B 5 toll 1.5"),
  () => parseNetwork("road A B 5 fee 10"),
  () => parseNetwork("road A B 5 toll 10 extra"),
  () => parseNetwork("lane A B 5"),
  () => parseNetwork("road A A 5"),
  () => parseNetwork("road A B 5\noneway B A 6"),
  () => addRoad(emptyNetwork(), "A", "B", { minutes: 1, tollCents: -5 }),
  () => addRoad(emptyNetwork(), "A", "B", { minutes: 1.5, tollCents: 0 }),
  () => addRoad(emptyNetwork(), "A", "B", { minutes: 1, tollCents: 0.5 }),
];
invalid.forEach((run, index) => {
  try {
    run();
    console.log(`${index + 1}: accepted`);
  } catch {
    console.log(`${index + 1}: refused`);
  }
});
console.log(`toll 0 accepted: ${costText(findRoad(parseNetwork("road A B 5 toll 0"), "B", "A")?.cost)}`);
