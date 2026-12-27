/** A world of packages/rift-world. Its build is in public/<slug>, where packages/rift-world/build_web.sh writes it. */
export type World = {
  slug: "shore" | "hills";
  name: string;
  /** The name in a sentence, such as "the shore". */
  called: string;
  description: string;
  lede: string;
  alt: string;
  megabytes: number;
  other: { href: string; label: string };
};

export const SHORE: World = {
  slug: "shore",
  name: "Snowy shore",
  called: "the shore",
  description: "Walk on a snowy shore at sunset in your browser. Rift makes the land and the traveller, and WebGPU draws them.",
  lede: "Walk on a shore at sunset in your browser. Rift makes the land, the trees, the traveller and each movement. WebGPU draws them.",
  alt: "A traveller in a red coat stands on a pebble beach with snow. A pier, a hut and mountains are in front of a low sun.",
  megabytes: 4,
  other: { href: "/hills", label: "see the green hills" },
};

export const HILLS: World = {
  slug: "hills",
  name: "Green hills",
  called: "the hills",
  description: "Walk through green hills with standing stones and a village at a lake, in your browser. Rift makes the land and the traveller, and WebGPU draws them.",
  lede: "You are one of the small people of the Irish stories. Follow the paths to a village at a lake, a ring of standing stones, a tomb, a tower and an old wood. Rift makes the land, the plants, the houses, the traveller and each movement. WebGPU draws them.",
  alt: "A small person with wild red hair and long pointed ears looks across a lake. They wear a green cape and a round shield. A bridge goes to an island with a round thatched house. Mountains are behind it.",
  megabytes: 7,
  other: { href: "/shore", label: "see the snowy shore" },
};
