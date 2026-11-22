// Routes through a road network.

import type { Cost, Network } from "./network.ts";

export type Preference = "fastest" | "cheapest";

export interface Route {
  // The places passed, from the start to the destination.
  stops: string[];
  cost: Cost;
}

// True when a is better than b under the preference: "fastest" compares
// minutes and then toll, "cheapest" compares toll and then minutes.
function better(a: Cost, b: Cost, prefer: Preference): boolean {
  const firstA = prefer === "fastest" ? a.minutes : a.tollCents;
  const firstB = prefer === "fastest" ? b.minutes : b.tollCents;
  if (firstA !== firstB) {
    return firstA < firstB;
  }
  const secondA = prefer === "fastest" ? a.tollCents : a.minutes;
  const secondB = prefer === "fastest" ? b.tollCents : b.minutes;
  return secondA < secondB;
}

function add(a: Cost, b: Cost): Cost {
  return { minutes: a.minutes + b.minutes, tollCents: a.tollCents + b.tollCents };
}

const NOTHING: Cost = { minutes: 0, tollCents: 0 };

// The best route under the preference, or undefined when the destination
// cannot be reached. "fastest" is the route with the fewest minutes and, among
// those, the lowest toll. "cheapest" is the route with the lowest toll and,
// among those, the fewest minutes. A route from a place to itself has one stop
// and costs nothing. When several routes are equal in both minutes and toll,
// which one is returned is not specified.
export function shortestRoute(network: Network, from: string, to: string, prefer: Preference): Route | undefined {
  if (!network.roadsFrom.has(from) || !network.roadsFrom.has(to)) {
    return undefined;
  }
  const best = new Map<string, Cost>([[from, NOTHING]]);
  const previous = new Map<string, string>();
  const done = new Set<string>();

  while (true) {
    let current: string | undefined;
    let currentCost = NOTHING;
    for (const [place, cost] of best) {
      if (!done.has(place) && (current === undefined || better(cost, currentCost, prefer))) {
        current = place;
        currentCost = cost;
      }
    }
    if (current === undefined) {
      return undefined;
    }
    if (current === to) {
      break;
    }
    done.add(current);
    for (const road of network.roadsFrom.get(current) ?? []) {
      const candidate = add(currentCost, road.cost);
      const known = best.get(road.to);
      if (known === undefined || better(candidate, known, prefer)) {
        best.set(road.to, candidate);
        previous.set(road.to, current);
      }
    }
  }

  const stops = [to];
  while (stops[0] !== from) {
    const before = previous.get(stops[0]);
    if (before === undefined) {
      return undefined;
    }
    stops.unshift(before);
  }
  return { stops, cost: best.get(to) ?? NOTHING };
}

// The cost of driving through the stops in the order given, using the direct
// road between each pair. Undefined when a pair has no direct road.
export function driveCost(network: Network, stops: string[]): Cost | undefined {
  let total = NOTHING;
  for (let i = 0; i + 1 < stops.length; i++) {
    const road = network.roadsFrom.get(stops[i])?.find((candidate) => candidate.to === stops[i + 1]);
    if (road === undefined) {
      return undefined;
    }
    total = add(total, road.cost);
  }
  return total;
}

// The places that can be reached from `from` in at most `limitMinutes`,
// in alphabetical order, with the minutes needed. The start is included (0).
export function reachableWithin(network: Network, from: string, limitMinutes: number): Array<[string, number]> {
  const result: Array<[string, number]> = [];
  for (const place of [...network.roadsFrom.keys()].sort()) {
    const route = shortestRoute(network, from, place, "fastest");
    if (route !== undefined && route.cost.minutes <= limitMinutes) {
      result.push([place, route.cost.minutes]);
    }
  }
  return result;
}

// The candidate that is the fewest minutes away from `from`; among equals, the
// first in alphabetical order. Undefined when none can be reached.
export function nearest(network: Network, from: string, candidates: string[]): string | undefined {
  let bestPlace: string | undefined;
  let bestMinutes = 0;
  for (const candidate of [...candidates].sort()) {
    const route = shortestRoute(network, from, candidate, "fastest");
    if (route !== undefined && (bestPlace === undefined || route.cost.minutes < bestMinutes)) {
      bestPlace = candidate;
      bestMinutes = route.cost.minutes;
    }
  }
  return bestPlace;
}

// A trip that visits the stops in the order given, taking the best route between
// each pair. Undefined when any leg is impossible. The stops of the result do
// not repeat the place where one leg ends and the next begins.
export function itinerary(network: Network, visits: string[], prefer: Preference): Route | undefined {
  if (visits.length === 0) {
    return undefined;
  }
  const stops = [visits[0]];
  let cost = NOTHING;
  for (let i = 0; i + 1 < visits.length; i++) {
    const leg = shortestRoute(network, visits[i], visits[i + 1], prefer);
    if (leg === undefined) {
      return undefined;
    }
    stops.push(...leg.stops.slice(1));
    cost = add(cost, leg.cost);
  }
  return { stops, cost };
}

// How much more it costs to go from `from` to `to` through `via` than to go
// there directly: the minutes and the toll of the trip through `via`, minus
// those of the direct trip. Undefined when either trip is impossible.
export function detour(network: Network, from: string, via: string, to: string, prefer: Preference): Cost | undefined {
  const direct = shortestRoute(network, from, to, prefer);
  const around = itinerary(network, [from, via, to], prefer);
  if (direct === undefined || around === undefined) {
    return undefined;
  }
  return {
    minutes: around.cost.minutes - direct.cost.minutes,
    tollCents: around.cost.tollCents - direct.cost.tollCents,
  };
}
