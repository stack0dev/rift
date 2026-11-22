// Routes through a road network.

import type { Network } from "./network.ts";

export interface Route {
  // The places passed, from the start to the destination.
  stops: string[];
  minutes: number;
}

// The route with the fewest minutes, or undefined when the destination cannot
// be reached. A route from a place to itself has one stop and takes 0 minutes.
// When several routes take the same number of minutes, which one is returned
// is not specified.
export function shortestRoute(network: Network, from: string, to: string): Route | undefined {
  if (!network.roadsFrom.has(from) || !network.roadsFrom.has(to)) {
    return undefined;
  }
  const best = new Map<string, number>([[from, 0]]);
  const previous = new Map<string, string>();
  const done = new Set<string>();

  while (true) {
    let current: string | undefined;
    for (const [place, minutes] of best) {
      if (!done.has(place) && (current === undefined || minutes < (best.get(current) ?? 0))) {
        current = place;
      }
    }
    if (current === undefined) {
      return undefined;
    }
    if (current === to) {
      break;
    }
    done.add(current);
    const minutesHere = best.get(current) ?? 0;
    for (const road of network.roadsFrom.get(current) ?? []) {
      const candidate = minutesHere + road.minutes;
      const known = best.get(road.to);
      if (known === undefined || candidate < known) {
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
  return { stops, minutes: best.get(to) ?? 0 };
}

// The minutes needed to drive through the stops in the order given, using the
// direct road between each pair. Undefined when a pair has no direct road.
export function driveTime(network: Network, stops: string[]): number | undefined {
  let minutes = 0;
  for (let i = 0; i + 1 < stops.length; i++) {
    const road = network.roadsFrom.get(stops[i])?.find((candidate) => candidate.to === stops[i + 1]);
    if (road === undefined) {
      return undefined;
    }
    minutes += road.minutes;
  }
  return minutes;
}

// The places that can be reached from `from` in at most `limitMinutes`,
// in alphabetical order, with the minutes needed. The start is included (0).
export function reachableWithin(network: Network, from: string, limitMinutes: number): Array<[string, number]> {
  const result: Array<[string, number]> = [];
  for (const place of [...network.roadsFrom.keys()].sort()) {
    const route = shortestRoute(network, from, place);
    if (route !== undefined && route.minutes <= limitMinutes) {
      result.push([place, route.minutes]);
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
    const route = shortestRoute(network, from, candidate);
    if (route !== undefined && (bestPlace === undefined || route.minutes < bestMinutes)) {
      bestPlace = candidate;
      bestMinutes = route.minutes;
    }
  }
  return bestPlace;
}

// A trip that visits the stops in the order given, taking the best route between
// each pair. Undefined when any leg is impossible. The stops of the result do
// not repeat the place where one leg ends and the next begins.
export function itinerary(network: Network, visits: string[]): Route | undefined {
  if (visits.length === 0) {
    return undefined;
  }
  const stops = [visits[0]];
  let minutes = 0;
  for (let i = 0; i + 1 < visits.length; i++) {
    const leg = shortestRoute(network, visits[i], visits[i + 1]);
    if (leg === undefined) {
      return undefined;
    }
    stops.push(...leg.stops.slice(1));
    minutes += leg.minutes;
  }
  return { stops, minutes };
}

// How many more minutes it takes to go from `from` to `to` through `via` than
// to go there directly. Undefined when either trip is impossible.
export function detour(network: Network, from: string, via: string, to: string): number | undefined {
  const direct = shortestRoute(network, from, to);
  const around = itinerary(network, [from, via, to]);
  if (direct === undefined || around === undefined) {
    return undefined;
  }
  return around.minutes - direct.minutes;
}
