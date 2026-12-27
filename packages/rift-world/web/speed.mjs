// Finds what a frame of a world costs on this device. It draws the same frames again and again, each time without one
// part of the picture, and the time that is saved is the time of the part.

const PARTS = [
  ["Shadows", ["solid_shade", "branch_shade", "body_shade"]],
  ["Shadows of branches", ["branch_shade"]],
  ["Land", ["land_corner"]],
  ["Grass", ["grass_corner"]],
  ["Flowers and stones", ["loose_corner"]],
  ["Trees and houses", ["solid_corner"]],
  ["Branches", ["branch_corner"]],
  ["Traveller", ["body_corner"]],
  ["Fur", ["fur_corner"]],
  ["Water", ["water_corner"]],
  ["Sky", ["sky_corner"]],
  ["Smoke, fire, and motes", ["smoke_corner", "flame_corner", "spark_corner", "mote_corner"]],
  ["Glow and colors", ["corner"]],
];
const FEW_PIXELS = 0.1; // a part of the size at which the pixels cost almost nothing
const FRAMES = 4; // `timeWithout` draws this many frames in a turn
const TURN = 700; // milliseconds of drawing for each number
const ROUNDS = 2; // a phone gets slower as it gets warm, so each part has its turn in each round

const wait = (ms) => new Promise((done) => setTimeout(done, ms));
const ms = (time) => `${Math.max(0, time).toFixed(1)} ms`;

/** Tests the speed of a world that runs. `onStep` gets how much of the test is done, from 0 to 1. The answer has a name and a value in each row. */
export async function testSpeed(world, onStep) {
  const steps = 3 + ROUNDS * (PARTS.length + 2);
  let done = 0;
  const step = () => onStep(++done / steps);

  await wait(1500);
  const first = world.frames();
  const begun = performance.now();
  await wait(3000);
  const rate = ((world.frames() - first) * 1000) / (performance.now() - begun);
  const work = world.work();
  const size = world.size();
  step();

  /** The time of a frame without some parts, over about `TURN` milliseconds. */
  async function timed(names) {
    const once = await world.timeWithout(names, 1);
    return world.timeWithout(names, Math.max(1, Math.min(200, Math.round(TURN / FRAMES / once))));
  }

  async function framesAt(part) {
    world.drawAt(part);
    world.play();
    await wait(800);
    world.pause();
    step();
  }
  await framesAt(FEW_PIXELS);
  const few = await timed([]);
  await framesAt(1);

  const sums = PARTS.map(() => 0);
  let whole = 0;
  let empty = 0;
  for (let round = 0; round < ROUNDS; round++) {
    const all = await timed([]);
    whole += all / ROUNDS;
    step();
    for (const [i, [, names]] of PARTS.entries()) {
      sums[i] += (all - (await timed(names))) / ROUNDS;
      step();
    }
    empty += (await timed(PARTS.flatMap(([, names]) => names))) / ROUNDS;
    step();
  }
  world.play();
  return [
    ["Frames in a second", rate.toFixed(0)],
    ["Size", `${size[0]} × ${size[1]}`],
    ["Processor, one frame", ms(work)],
    ["Graphics, one frame", ms(whole)],
    ["Graphics, very few pixels", ms(few)],
    ["Graphics, empty frame", ms(empty)],
    ...PARTS.map(([name], i) => [name, ms(sums[i])]),
  ];
}
