// A road network.
//
// Network text, one road per line:
//
//   road <place> <place> <minutes> [toll <cents>]     can be driven both ways
//   oneway <from> <to> <minutes> [toll <cents>]       can be driven one way only
//
// Empty lines and lines that start with # are skipped. Minutes are a whole
// number, 1 or more. A toll is a whole number of cents, 0 or more, and is 0
// when it is left out. There is at most one road from one place to another;
// a second one for the same pair and direction is an error.

export interface Cost {
  minutes: number;
  tollCents: number;
}

export interface Road {
  from: string;
  to: string;
  cost: Cost;
}

export interface Network {
  // Roads leaving each place, in the order they were added.
  roadsFrom: Map<string, Road[]>;
}

export class NetworkError extends Error {}

export function emptyNetwork(): Network {
  return { roadsFrom: new Map() };
}

function ensurePlace(network: Network, place: string): Road[] {
  let roads = network.roadsFrom.get(place);
  if (roads === undefined) {
    roads = [];
    network.roadsFrom.set(place, roads);
  }
  return roads;
}

export function findRoad(network: Network, from: string, to: string): Road | undefined {
  return network.roadsFrom.get(from)?.find((road) => road.to === to);
}

// Adds a road in one direction.
export function addRoad(network: Network, from: string, to: string, cost: Cost): void {
  if (from === to) {
    throw new NetworkError("a road must join two different places");
  }
  if (!Number.isInteger(cost.minutes) || cost.minutes < 1) {
    throw new NetworkError("minutes must be a whole number, 1 or more");
  }
  if (!Number.isInteger(cost.tollCents) || cost.tollCents < 0) {
    throw new NetworkError("a toll must be a whole number of cents, 0 or more");
  }
  if (findRoad(network, from, to) !== undefined) {
    throw new NetworkError(`there is already a road from ${from} to ${to}`);
  }
  // Each road gets its own copy, so that changing one road changes no other.
  ensurePlace(network, from).push({ from, to, cost: { minutes: cost.minutes, tollCents: cost.tollCents } });
  ensurePlace(network, to);
}

export function parseNetwork(text: string): Network {
  const network = emptyNetwork();
  for (const raw of text.split("\n")) {
    const line = raw.trim();
    if (line === "" || line.startsWith("#")) {
      continue;
    }
    const words = line.split(/\s+/);
    const hasToll = words.length === 6 && words[4] === "toll" && /^\d+$/.test(words[5]);
    if ((words.length !== 4 && !hasToll) || (words[0] !== "road" && words[0] !== "oneway") || !/^\d+$/.test(words[3])) {
      throw new NetworkError(`cannot read "${line}"`);
    }
    const cost: Cost = { minutes: Number(words[3]), tollCents: hasToll ? Number(words[5]) : 0 };
    addRoad(network, words[1], words[2], cost);
    if (words[0] === "road") {
      addRoad(network, words[2], words[1], cost);
    }
  }
  return network;
}

export function places(network: Network): string[] {
  return [...network.roadsFrom.keys()].sort();
}

// Removes the road from one place to another (that direction only).
// Returns false when there is no such road.
export function closeRoad(network: Network, from: string, to: string): boolean {
  const roads = network.roadsFrom.get(from);
  const index = roads === undefined ? -1 : roads.findIndex((road) => road.to === to);
  if (roads === undefined || index < 0) {
    return false;
  }
  roads.splice(index, 1);
  return true;
}

// Makes the road from one place to another slower (that direction only), for
// road works: its minutes are multiplied by percent/100 and rounded up. The
// toll stays as it is.
// Returns false when there is no such road.
export function slowRoad(network: Network, from: string, to: string, percent: number): boolean {
  const road = findRoad(network, from, to);
  if (road === undefined) {
    return false;
  }
  road.cost.minutes = Math.ceil((road.cost.minutes * percent) / 100);
  return true;
}

export interface NetworkStats {
  places: number;
  roads: number;
  totalMinutes: number;
  longest: Road | undefined;
}

// Counts every direction of a road as one road. The longest road is the one
// with the most minutes; among equals, the first by from and then to.
export function networkStats(network: Network): NetworkStats {
  let roads = 0;
  let totalMinutes = 0;
  let longest: Road | undefined;
  for (const place of places(network)) {
    const leaving = [...(network.roadsFrom.get(place) ?? [])].sort((a, b) => (a.to < b.to ? -1 : 1));
    for (const road of leaving) {
      roads += 1;
      totalMinutes += road.cost.minutes;
      if (longest === undefined || road.cost.minutes > longest.cost.minutes) {
        longest = road;
      }
    }
  }
  return { places: network.roadsFrom.size, roads, totalMinutes, longest };
}
