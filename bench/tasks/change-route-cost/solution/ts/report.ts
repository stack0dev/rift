// Text for drivers and planners.

import { networkStats } from "./network.ts";
import type { Network } from "./network.ts";
import { reachableWithin, shortestRoute } from "./routing.ts";
import type { Preference, Route } from "./routing.ts";

// 95 -> "1 h 35 min", 60 -> "1 h 0 min", 35 -> "35 min"
export function formatMinutes(minutes: number): string {
  if (minutes < 60) {
    return `${minutes} min`;
  }
  return `${Math.floor(minutes / 60)} h ${minutes % 60} min`;
}

// 350 -> "toll 3.50", 0 -> "no toll"
export function formatToll(tollCents: number): string {
  if (tollCents === 0) {
    return "no toll";
  }
  return `toll ${Math.floor(tollCents / 100)}.${String(tollCents % 100).padStart(2, "0")}`;
}

export function describeRoute(route: Route | undefined): string {
  if (route === undefined) {
    return "no route";
  }
  return `${route.stops.join(" -> ")} (${formatMinutes(route.cost.minutes)}, ${formatToll(route.cost.tollCents)})`;
}

export function describeTrip(network: Network, from: string, to: string, prefer: Preference): string {
  return `${from} to ${to}: ${describeRoute(shortestRoute(network, from, to, prefer))}`;
}

export function describeNetwork(network: Network): string {
  const stats = networkStats(network);
  const longest = stats.longest === undefined
    ? "none"
    : `${stats.longest.from} -> ${stats.longest.to} (${formatMinutes(stats.longest.cost.minutes)})`;
  return `${stats.places} places, ${stats.roads} roads, ${formatMinutes(stats.totalMinutes)} of road, longest ${longest}`;
}

export function describeReach(network: Network, from: string, limitMinutes: number): string {
  const reached = reachableWithin(network, from, limitMinutes)
    .map(([place, minutes]) => `${place} ${minutes}`)
    .join(", ");
  return `within ${formatMinutes(limitMinutes)} of ${from}: ${reached}`;
}
