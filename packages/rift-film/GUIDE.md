# Making a film

This is all you need for a film of footage, photos, text, solid things, and sound, such as an ad.
Copy `spot.rift`, a complete ad of 6 seconds, give its module another name, and change it. The other
files of the package are only needed for more than this page has, such as drawings and particles
(`README.md`).

## Commands

```sh
sh packages/rift-film/film.sh ad.rift check                  # finds stutter, shakes, text that is covered or hard to read, dangerous flashes, and the levels of the sound
sh packages/rift-film/film.sh ad.rift solids 2.5             # lists the solids of a frame: sizes, places, holes, and which ones touch
sh packages/rift-film/film.sh ad.rift sheet sheet.png 24     # 24 moments in one picture
sh packages/rift-film/film.sh ad.rift still 4.8 still.png    # one frame, full size
sh packages/rift-film/film.sh ad.rift render ad.mp4          # the video; later only what changed is drawn again
sh packages/rift-film/film.sh ad.rift render s.mp4 small     # 720 pixels, for a phone
```

Each one checks the program first and prints its errors. An ad of 20 seconds renders in about 10
seconds. Solid letters add up to a minute, and solids inside glass add more (see Solids). So look at
a `sheet`, run `check`, and render. Give the program the whole paths of its media, such as
`/Users/me/ad/media/clip.mp4`.

## Settings

One program can make many videos. Name what may change, and use `given.args` in `desk.run`.

```rift
const given = settings.read(program_args(), [
  settings.words("button", "Try it today"),              // also number, color, switch (yes or no), and choice
  settings.color("accent", "ff5a36"),
])?
const accent = settings.color_of(given, "accent")?         // also value_of (the text), number_of, and is_on
```

```sh
sh packages/rift-film/film.sh ad.rift render blue.mp4 --set accent=2f7cff --set "button=Get it now"
sh packages/rift-film/film.sh ad.rift render fr.mp4 --settings french.json      # {"button": "Essayer"}
```

A name or a value that the film does not take is an error, and the message lists the settings.

## Flashes

`check` finds more than 3 flashes in a second over a large part of the picture, by WCAG 2.3.1. They
can cause a seizure. A flash is a change of the light by a tenth or more and back, or a change to a
saturated red and back. Parts of the picture that flash one after the other count together. Make the
flashes fewer, smaller, or weaker.

## The form of a film

A scene is a length and a function from its time to a frame. The frame must depend on the time alone.

```rift
cut.scene(seconds, fn(t: F64) -> film.Frame { return film.frame(back_color, layers) })
cut.entering(scene, cut.Enter.Cut)             // also Fade(s), Push(s), Lift(s), Dive(s). The default is Dive(0.5)
cut.film_of(1080, 1920, 30, scenes, sound)     // width, height, frames a second
```

A change of scenes takes its time from both scenes: the film is shorter by it. `cut.starts(scenes)`
gives the times at which they start. The short side of the stage is 1080 units, its middle is at 0, 0,
and y goes up, so a tall stage goes from -540 to 540 and from -960 to 960. Layers go from the back to
the front, and `reel.over([a, b, c])` joins lists of them.

## Clips and photos

```rift
const c = clips.open(path)?                              // c.wide, c.high, c.seconds, c.rate
const s = clips.shot(c, 12.4, 2.5, 1.0, 30)              // from 12.4 s in the clip, for 2.5 s, speed, rate of the film
const s = reel.Shot { ..s, from: 1.0, to: 1.08, focus_x: 0.35, pan_x: 0.1, kick: 0.0 }
const s = clips.steady(c, s, stage)?                     // last: holds it against a shaking camera
reel.footage(stage, s, t)                                // one layer that fills the stage
reel.shot(photo_path, 2.5)                               // a photo
film.shown(film.Picture { ..film.picture(path, 0.0, 600.0, 400.0), round: 30.0 }) // a logo or a box; keeps its form and is cut to fill
```

Call `clips.` functions in `main`, before the scenes. `clips.shot` moves the start and the speed a
little, so that no frame repeats. A clip of 24 frames a second in a film of 30 stutters at speed 1:
make the film 24 when most clips are 24.

`focus_x` and `focus_y` are the place in the picture that is in the middle of the stage: 0, 0 is the
top left, and 1, 1 the bottom right. Read them from a still of the clip: a face at 35% of the width
has `focus_x: 0.35`. `from` and `to` are the zoom at the start and the end, and 1 fills the stage.
`kick` is how much larger the shot comes in, 0.045 when you do not set it. `grade` is
`film.Grade { saturation: 1.0, contrast: 1.0, brightness: 1.0, warmth: 0.0 }`.

To look at a clip, take frames with `ffmpeg -ss 12 -i clip.mp4 -frames:v 1 frame.png`, or many in one
picture: `ffmpeg -i clip.mp4 -vf "fps=1,scale=240:-1,tile=6x4" -frames:v 1 clip.png`.

## Pin things to footage

`track.` follows a thing through a clip, so that a sign stays on a wall and a label stays at a lamp
while the camera moves.

```rift
const floor = track.flat([film.point(0.31, 0.67, 0.0), film.point(0.75, 0.67, 0.0), film.point(0.9, 0.87, 0.0), film.point(0.03, 0.87, 0.0)])
const f = track.kept("floor.track", c, floor, 3.0, 1.0, 10.1)?       // in `main`: the corners at 3 s, followed from 1 s to 10.1 s of the clip
const l = track.kept("lamp.track", c, track.thing(0.46, 0.43, 0.05, 0.065), 3.0, 1.0, 10.1)? // its middle, width, and height

const under = reel.footage(stage, s, t)                              // the footage of this moment. Pass it on with each question
track.pinned(f, under, 1200.0, 1800.0, layers)                       // layers on the floor: 0, 0 is its middle, and it is 1200 by 1800
track.where(l, under)                                                // Some(p) with the middle of the lamp on the stage, or None
track.marked(f, under, film.hex("00ff88"))                           // the edge of the area, to look at in a draft
```

Places are parts of the picture: 0, 0 is the top left, and 1, 1 the bottom right. Read them from a
still of the clip at the time that you give.

- `track.flat(corners)` is for a screen, a page, a sign, a wall, or a floor. The corners go from the
  top left with the hands of a clock, and they are those of a rectangle in the real place, so on a
  floor the far side is shorter. Its layers lie on it as paint does.
- `track.thing(x, y, wide, high)` is for a thing that turns in the picture and comes closer.
  `track.spot(x, y)` is for a small spot that only goes to other places.
- An area needs something to see: corners, letters, a pattern, or marks. White paint alone is an
  error. A larger area on the same flat thing is steadier, and layers may use a part of it.
- When something else covers the area, the track has no place there, and `pinned` gives no layers.
  `track.bridged(f, 0.5)` fills gaps of up to 0.5 s. A thing that passes in front of a part of the area
  does no harm, but it does not cover the layers: they are on top of it.
- `track.shown(f)` is the part of the frames that have the area. `track.calm(f, 2.0)` takes out small
  shakes. Look at `track.marked` in a few stills before you use a track.
- `track.kept` works a track out once and keeps it in a file. `track.follow` has no file. Ten seconds
  take about ten seconds. Pins are gone after the end of the track, but a track to the end of the clip
  also has the last frame, which the clip goes on to show.

Solids that stand on a flat area:

```rift
match track.standing(f, under, stage, 1200.0, 1800.0, 62.0) {
  Some(on) => {
    const cone = film.solid(body, film.within(on.place, film.move(-330.0, 0.0, -300.0)), orange)
    film.Frame { ..frame, world: Some(film.World { camera: on.camera, solids: [cone], lamps: lamps, sky: film.gray(0.9), horizon: film.gray(0.6), ground: film.gray(0.4), backdrop: false }) }
  }
  None => frame
}
```

In `on.place`, y goes up from the area, x goes to its right side, and z to its lower side. The last
number is the angle that the camera of the clip sees from the bottom of the picture to the top: about
40 for a phone held flat, and 65 for one held upright. Keep the middle of the picture in the middle of
the stage. The solids give no shadow to the footage, so pin one under them, before
`film.world_layer(1.0)`: `film.soft(-330.0, 300.0, 380.0, 380.0, 50.0, 75.0, film.fade(film.gray(0.0), 0.8))`.

## Text

```rift
const heavy = letters.open("Montserrat.ttf", 800.0, 1)?  // a TrueType file, the weight, and a number of its own
const area = reel.safe(stage)                            // .left .right .low .high: what apps do not cover
const wide = area.right - area.left
const lines = [
  reel.line("SLEEP", 140.0, white, 0.1),                 // lands with force at 0.1 s
  reel.Line { ..reel.rising("BETTER", 140.0, blue, 0.4), face: Some(light), gap: 10.0 }, // its letters come up
]
reel.left(heavy, lines, area.left, wide, area.low + 300.0, t).layers  // starts at the left; the last number but one is the top
reel.block(heavy, lines, wide, 700.0, t).layers          // in the middle. `.low` is where a block ends
reel.even(heavy, lines, wide)                            // the lines with one size, at which all of them fit
reel.button(heavy, "Book now", 56.0, top, color, ink, 1.0, t).layers
words.line(words.style(light, 48.0, white), "small text", x, y, 0.5) // stands on y; 0 left, 0.5 middle, 1 right
```

A line that is too wide gets smaller. Give every face to `desk.run` at the end of `main`, or its
letters are an error. A weight counts for a variable font. `film.hex("ff5a36")` is a colour, and
`film.fade(color, 0.5)` lets light through.

Make footage dark under light text: `reel.shade_low(stage, color, 0.8, 0.6)` from the bottom to 60%
of the height, and `reel.shade_top`. Put them between the footage and the text.

`check` says which text is hard to read. Give it another colour, or make what is behind it darker with
a shade or with `film.soft(x, y, wide, high, radius, edge, film.fade(color, 0.8))`, a box whose edges
fade over `edge`. For letters of dark metal with bright edges, trust your eyes and not `check`.

## Photos and logos

```rift
film.moved([film.shown(film.picture("logo.png", 0.0, 620.0, 232.0))], film.move(x, y, 0.0)) // time in a clip, width, height; x, y is its middle
film.shown(film.Picture { ..film.picture(path, 0.0, 800.0, 600.0), round: 40.0, zoom: 1.2, focus_x: 0.3 }) // round corners; which part shows
film.masked([picture], [film.soft(0.0, 0.0, 600.0, 400.0, 0.0, 100.0, film.gray(1.0))]) // edges that fade over 100: the box is 200 smaller than the picture
```

A picture fills its box and keeps its form, so give a logo a box of its own form, or it loses its ends.
A photo or a clip over the whole stage is a `reel.shot`. When you move one, its edge can show. Hide
the edge with a mask that fades, as above.

## Movement

```rift
motion.part(t, start, length)                            // 0 to 1
motion.arrive(x)  motion.travel(x)  motion.mix(a, b, x)  // comes to rest; starts and ends softly; between a and b
film.faded(layers, motion.part(t, 0.5, 0.4))             // fades in
film.moved(layers, film.move(x, y, 0.0))                 // also film.spot(x, y, size)
film.box(x, y, wide, high, radius, color)                // x, y is its middle
```

## Solids

Letters and things of metal, glass, or plastic, over the footage. Places are those of the stage: a
solid is where a layer with the same `x` and `y` is.

```rift
const gold = solids.shiny(film.hex("f2b632"))                     // metal that stays easy to read
const bottle = film.tube([film.section(0.0, -1.0, 0.0, 0.34, 0.34), film.section(0.0, 0.3, 0.0, 0.34, 0.34),
  film.section(0.0, 0.6, 0.0, 0.11, 0.11), film.section(0.0, 1.0, 0.0, 0.11, 0.11)], 0.15) // in `main`, before the scenes

cut.scene(3.0, fn(t: F64) -> film.Frame {
  const size = wide / solids.width(heavy, "25.5%")                // the size at which it fills the width
  const all = list_concat(solids.word(heavy, "25.5%", size, area.left, 200.0, 0.0, gold, t - 0.3), [ // comes in at 0.3 s
    film.solid(bottle, film.within(solids.place(0.0, -300.0, 0.0, 260.0), film.turn_y(t * 40.0)), film.glass(film.hex("9fe0c0"), 0.02, 0.0)),
  ])
  const layers = [reel.footage(stage, s, t), film.world_layer(1.0)] // where the solids are among the layers
  return film.Frame { ..film.frame(navy, layers), world: Some(solids.world(stage, blue, all)) } // blue is the light on the edges
})
```

`solids.word(face, text, size, x, y, align, material, time)` stands on `y`, as `words.line` does.
`solids.place(x, y, z, size)` is a place with a size, and `z` brings it in front of other solids. Put
turns inside it: `film.turn_x`, `turn_y`, and `turn_z` in degrees, and more than one with
`film.places([solids.place(...), film.turn_y(20.0), film.turn_x(10.0)])`.

- `film.Body.Ball` has a radius of 1. `film.Body.Block(0.5, 0.3, 0.1, 0.02)` has half of each side,
  and how round its edges are. `film.Body.Ring(0.1)` has a radius of 1, and this is how thick it is.
- `film.tube(sections, round)` goes through its sections with a smooth line. A section is `x, y, z`,
  and half of the width and of the depth there. It makes bones, bottles, cables, limbs, and coins
  (two sections close to each other in `z`). `round` is 0 for flat ends and 1 for round ones. Two
  sections at one place with other widths make a step.
- `film.plastic(color, 0.3)`, `film.metal(color, 0.2)`, `film.glass(color, 0.02, 0.0)`, and
  `film.lit(color)`, which gives light. The number is 0 for a mirror and 1 for matt.
- `film.wax(color, 0.4, deep)` and `film.skin(color, 0.4, deep)` let light into the solid, so thin
  parts shine when a lamp is behind them. `deep` is how far light goes inside, about a fifth of how
  thick the solid is. A number that is too large takes the colour away. It needs a closed body.

Wood, stone, brushed metal, and marks of use:

```rift
const oak = film.wood(film.hex("c98f55"), film.hex("6e3f1c"), 0.4, 0.05)      // the light and the dark part of the rings
const leg = film.Material { ..oak, finish: film.Finish { ..oak.finish, along: film.point(0.0, 1.0, 0.0), seed: 3.0 } }
const stone = film.marble(film.gray(0.93), film.hex("3a4048"), 0.12, 0.45)    // the stone and its veins
const plate = film.brushed(film.hex("c9ccd1"), 0.4, 0.006)                    // lines along x
const lid = film.spun(film.hex("d9b27a"), 0.4, 0.006)                         // lines around y
const paint = film.worn(film.plastic(film.hex("1f6f8b"), 0.3), 0.45, film.metal(film.hex("b9b4ac"), 0.3), 0.18)
const phone = film.smudged(film.plastic(film.gray(0.05), 0.05), 0.6, 0.6)
const face = film.printed(film.metal(film.gray(0.95), 0.3), "coin.png", 0.002)  // the photo of a coin
```

- The third number of `wood` and `marble` is how rough they are: 0.2 for varnish, 0.5 for bare wood.
- The last number of each is a size in the lengths of the body: how wide a ring of the tree is, how far
  the veins are apart, how wide a line of the metal is, or how large a worn spot or a smudge is. A
  block that is 0.5 in half looks right with rings of 0.05, veins of 0.4, and lines of 0.006.
- The pattern goes through the whole body, so a hole and a cut show the same rings as the side.
  `finish.along` is the direction of the fibres, the veins, or the lines. `finish.seed` gives another
  piece of the same wood, so set it for things that stand next to each other. `solids.word` does this
  for its letters.
- `film.worn(material, much, under, size)` takes off edges first and then spots. 0.3 is used and 0.7 is
  old. Edges wear when they are round over less than about `size` / 4. An edge that is not round at all
  does not wear, so give a block a little `round`.
- `film.smudged(material, much, size)` dulls what the surface mirrors, so it shows where a lamp is seen
  in metal, glass, or shiny plastic. `worn` and `smudged` go on any material, and on each other: they
  share one size, that of the last one.
- `film.printed(material, path, high)` puts a picture on a solid, such as a label, a screen, or the face of
  a coin. The picture goes from -1 to 1 across the body and stands upright as seen from the front, so
  put it on a flat form: `film.raised(pen.circle(0.99), 0.004, 0.0)` for a disc, or a thin block. It
  multiplies the colour of the material. It is a pattern, so it takes the place of wood or lines.
- What is light in the picture is up to `high` higher, so its edges catch light: 0.0 for a print, and
  0.002 for the photo of a coin. A higher number shows the noise of a photo as bumps. A photo of a real
  thing looks more real than a relief that is made by hand.
- A picture that is not there and a video are errors.
- The finish has no effect on fur and smoke.

Bodies can be made from paths and from other bodies:

```rift
// In `main`, before the scenes: a cup, a plate with a hole, and a logo.
const cup = film.turned([film.point(0.0, 0.0, 0.0), film.point(0.45, 0.0, 0.0), film.point(0.45, 1.0, 0.0),
  film.point(0.39, 1.0, 0.0), film.point(0.39, 0.07, 0.0), film.point(0.0, 0.07, 0.0)], 0.03)
const handle = film.part(film.Body.Ring(0.18), film.places([film.move(0.5, 0.52, 0.0), film.scale(0.27, 0.27, 0.27)]))
const room = film.part(film.raised(pen.circle(0.4), 2.0, 0.0), film.places([film.move(0.0, 1.07, 0.0), film.turn_x(90.0)]))
const mug = film.without(film.together([film.part(cup, film.move(0.0, 0.0, 0.0)), handle], 0.04), [room], 0.01)
const plate = film.without(film.Body.Block(1.0, 0.6, 0.05, 0.02), [film.part(film.raised(pen.circle(0.2), 1.0, 0.0), film.move(0.5, 0.0, 0.0))], 0.01)
const logo = film.raised(pen.changed(pen.svg("M0 0L10 0L5 8Z")?, fn(q: film.Point) -> film.Point { return film.times(q, 0.1) }), 0.2, 0.03)
```

- `film.raised(path, depth, round)` gives a path a depth, such as a logo or a hole for a drill.
- `film.turned(points, round)` turns a line around the y axis, such as a cup, a wheel, or a vase. The
  line goes from one end of the axis to the other, and `x` is how far it is from the axis. A line that
  ends where it starts makes a ring.
- `film.together(parts, round)` makes one body from all, `film.without(body, parts, round)` cuts the
  parts out of the body, and `film.shared(parts, round)` keeps what is in every part.
  `film.part(body, place)` puts a body at a place. `round` is the radius of the seam: a joint gets
  filled, and the edge of a cut gets round. These bodies can be parts of others.
- `film.relief(heights, across, depth)` makes a surface from rows of heights, 0 to 1, with the top row
  first, such as the face of a coin or a map. `across` is how many heights a row has. The surface looks
  to the front and has a half side of 1. A height of 1 is `depth` in front, and a height of 0 is a hole.
  It has no sides and no back, so put it on another body, such as a disc for a coin.
- A tube, a relief, the ground, fur, and smoke cannot be a part.
- Such a body takes 0.2 to 3 seconds to make, once. So make it outside of `draw`, and move it with its
  place. Its smallest detail is 1/160 of its longest side, and each edge is round over that at least.

`check` finds what is wrong with solids: two that almost touch (a gap under 1% of the smaller one), a
body in more than one piece, a solid inside another one where nobody sees it, and one that is never in
the picture. `solids SECONDS` lists the solids of a frame, so a model can be put right without a look
at it:

```
solid 1 (2 bodies together): middle -1.894 0.475 0.000, size 1.068 0.950 0.855, on the stage -926 to -526 across and -197 to 207 up, 1 piece, 1 hole, volume 0.164
solid 0 (ground) and solid 1 (2 bodies together) touch
solid 0 (ground) and solid 4 (raised path): a gap of 0.071
```

The middle, the size, and the gaps are in the lengths of the world. A hole goes through the body, as in
a ring. A hollow is closed on all sides.

A photo of things in a studio, with paper behind them, lamps, and a camera that has all of them in its
view:

```rift
// In `main`, before the scenes.
const things = [film.solid(mug, film.turn_y(30.0), film.plastic(film.hex("f4efe6"), 0.2))]
const shot = photo.shot([], stage, photo.setup(photo.Light.Soft, film.hex("d98c6a")), things)?
const scene = cut.scene(3.0, fn(t: F64) -> film.Frame { return photo.frame(shot, things) })
```

- The lights are `photo.Light.Soft`, which suits most things, `Window`, one warm lamp at the left,
  `Edges`, for dark paper with metal and glass, and `Bright`, for white paper in a shop.
- Places are in lengths of your own, not those of the stage: put each thing on a `y` of 0. The paper is
  under the lowest one. The things can have any size.
- For letters, give the faces: `photo.shot([heavy], ...)`.
- `photo.Setup { ..photo.setup(light, paper), turn: -25.0, up: 30.0 }` moves the camera around and up.
  `area: Some(film.Area { left: 100.0, low: -350.0, right: 850.0, high: 350.0 })` is the part of the
  stage that the things fill, so there is room for text at the left. `blur: 0.5` puts what is in
  front and behind out of focus.
- Make the shot once. When the things move, give it the solids of the first and the last moment in one
  list, and `frame` those of `t`.
- `photo.frame` has only the solids. For text, use
  `film.Frame { ..photo.frame(shot, things), layers: list_concat([film.world_layer(1.0)], text) }`.

Smoke and fur are solids too:

```rift
const coat = film.Fur { ..film.fur(film.Body.Ball, 60000, 0.3, 0.008), lean: film.point(0.0, -0.5, 0.0) } // in `main`

const at = solids.place(-300.0, 0.0, 0.0, 200.0)
const all = [
  film.solid(film.Body.Ball, at, film.plastic(film.hex("6b4a2a"), 0.9)),         // the skin under the fur, darker
  film.solid(film.Body.Fur(coat), at, film.plastic(film.hex("c98a4b"), 0.3)),    // the hairs, at the same place
  film.smoke(film.Smoke { ..film.cloud(16.0, 0.5), drift: film.point(0.0, 0.0 - t * 0.5, 0.0), change: t * 0.3 },
    solids.place(400.0, 0.0, 0.0, 150.0), film.gray(0.95)),
]
```

- `film.fur(body, hairs, long, thick)` has its lengths in those of the body, up to 2,000,000 hairs.
  `lean` is the way the hairs lie, `wild` how much they differ, and `curl` how much they curl. `rough`
  of the material is 0.2 for shiny hair and 0.5 for wool. Make the fur outside of `draw`: 100,000
  hairs take 0.4 seconds to grow, once.
- `film.fog(density)` fills a box evenly. With 0.1 to 0.3 and a small strong lamp behind letters, it
  shows beams of light. A density that grows from 0 lets it come in. `film.cloud(density, swirl)` is a
  ball with swirls of that size. `drift` and `change` move the swirls.

`deep`, `density`, and `swirl` count in the lengths of the world. With `solids.world`, 100 of the stage are 1:
a ball with a size of 200 is 4 thick, so its `deep` is up to 0.8, and light meets fog of 0.2 once in
500 of the stage.

A scene with solid letters takes 40 to 130 milliseconds a frame to draw, so 3 seconds take 4 to 12.
Solids inside glass that fill the frame take 400 to 700, so 3 seconds take up to a minute. Finishes
add about a third. Fog, clouds, wax, and fur take longer: a frame of 1920 by 1080 in full quality
took 1 second with wax, 2 to 6 with smoke, and 8 to 15 with fur that fills it. Keep such scenes
short, and look at them with `draft`. Use one tube and not many balls that overlap, which take up to
ten times as long. A frame has one world, so put all its solids in one list. In a change of scenes
only one of the two shows its solids, so for a title that stays while the footage changes, make one
scene and fade the footage in it.

The studio does not see gaps and walls under 0.003. Make a world of small things, in metres, larger: `film.larger(world, 10.0)`
gives the same picture with all lengths 10 times as long.

Glass shows the layers below `film.world_layer`: bent through a ball or a bottle, and straight through
a thin `film.Body.Block`. Rough glass, such as 0.3, shows them blurred.

### Cloth

`cloth.rift` moves flags, sheets, capes, and skirts. `run` works out the movement before the film starts, and
`solid` gives the cloth at a time.

```rift
const flag = cloth.sheet(cloth.cotton(), film.point(-0.7, 1.9, 0.0), film.point(1.5, 0.0, 0.0), film.point(0.0, -0.95, 0.0), 0.03)
const pole = list_map(list_range(0, flag.down), fn(j: I64) -> cloth.Held { return cloth.held(flag, 0, j, fn(t: F64, p: film.Point) -> film.Point { return p }) })
const blows = cloth.run(flag, cloth.Stage {
  ..cloth.stage(pole, []),
  wind: cloth.gusts(film.point(7.0, 0.0, 1.5), 0.5),     // metres a second, and how much it changes
  before: 2.0,                                           // it blows for 2 seconds before the film starts
}, 4.0)
const solids = [cloth.solid(blows, t, film.plastic(film.hex("e8442e"), 0.8))]
```

- Lengths are in metres. The cloth of 1.5 by 0.95 metres above has 1,683 points, and takes about a second for each
  second of film. Half the cell takes four times as long.
- The fabrics are `silk`, `cotton`, `wool`, and `canvas`. Change one with `cloth.Fabric { ..cloth.silk(), stiff: 0.05 }`.
- `cloth.sheet` is flat, `cloth.round` is a skirt, and `cloth.shaped` takes any form as a function of two numbers.
- `cloth.top(c, 4)` holds each fourth point of the top edge, as rings hold a curtain. `cloth.held` moves a point with a
  hand, and `cloth.until(points, 1.5)` lets go at a time, for a product under a sheet.
- The things under a cloth are `Floor`, `Ball`, `Rod`, and `Form`, a function that says how far a point is from any
  surface. `cloth.person(body, pose, place, 0.035, seconds)` has the parts of a person, for a cape or a dress.
- Only the points of the cloth stop at things. An edge that is thinner than a cell can show through it.
- `cloth.printed(material, "flag.png")` puts a picture on the cloth, which bends with it. Do not use `film.printed`
  here: its picture stays where it is while the cloth moves.

### Water and other liquids

`liquid.rift` moves water, milk, paint, and honey. They fall, splash, fill a glass, and flow around things.

```rift
// In `main`, before the film. A box of the world with cells of 2.2 millimetres.
const pour = liquid.Tank {
  ..liquid.tank(liquid.water(), film.point(-0.06, 0.0, -0.06), film.point(0.06, 0.2, 0.06), 0.0022),
  walls: false,                                                    // what goes out of the box is gone
  things: [liquid.glass(film.point(0.0, 0.0, 0.0), 0.042, 0.125, 0.0055)],
  spouts: [liquid.spout(film.point(0.012, 0.196, 0.0), film.point(-0.1, -0.7, 0.0), 0.0075, 0.2, 2.6)],
}
const water = liquid.kept("pour.bin", pour, 4.0)?

// In the scene. The camera, the lamps, and the solids are in metres.
const solids = list_push(liquid.solids(water, t, liquid.clear(film.hex("eaf6ff"))), glass)
const world = film.larger(film.World { camera: camera, solids: solids, lamps: lamps, sky: sky, horizon: horizon, ground: ground, backdrop: true }, 10.0)
```

- Lengths are in metres, and speeds in metres a second. A real size looks right: a drop is 0.005, and a glass is 0.1 high.
  A film of a small splash shows it at a tenth of its speed: `liquid.solids(crown, t / 10.0, paint)`.
- `parts` are there from the start or fall at a time: `liquid.pool(low, high)` and `liquid.drop(time, at, r, speed)`.
  `liquid.spout(at, speed, r, from, until)` pours.
- `things` are those of `cloth.rift`: `Floor`, `Ball`, `Rod`, and `Form`, and they can move. A wall must be 2 cells thick
  or more. `liquid.glass(at, r, high, thick)` is only the form that holds the liquid. Draw the glass itself with
  `film.turned`, with walls 0.0003 thinner on the inside, so that the two surfaces are not at one place.
- What is thinner than 2 cells breaks into drops. Half the cell takes more than ten times as long. The glass above has 280,000
  cells and takes a minute or two, so try a film with large cells first.
- `liquid.kept` works out the movement once and keeps it in a file, up to 100 megabytes or more for each second. It works it out
  again when the tank changes. `liquid.run` does not write a file.
- `liquid.clear(color)` is the material of water. For honey use `film.Material { ..liquid.clear(film.hex("f0a017")), index: 1.49 }`,
  and for milk and paint `film.plastic(color, 0.15)`.

## Models

A model from Blender, Meshy, Mixamo, or a library of models, with its pictures, bones, and movements.
Save it as a GLB file.

```rift
const fox = model.open("fox.glb")?                                 // in `main`, before the film
const walk = model.clip(fox, "Walk")?                              // an error has the names of the movements
const run = model.clip(fox, "Run")?

cut.scene(4.0, fn(t: F64) -> film.Frame {
  // From the walk to the run in the third second.
  const pose = model.mixed(model.posed(fox, walk, t), model.posed(fox, run, t), motion.part(t, 2.0, 1.0))
  const at = film.places([film.move(0.0, 0.0, 0.0), film.turn_y(40.0), model.standing(fox, 1.0)]) // 1 high, on y = 0
  return photo.frame(shot, model.solids(fox, pose, at))            // `shot` is from `photo.shot`
})
```

- `model.posed(m, clip, time)` starts the movement again when it is over, and `model.held` keeps its
  last pose. `m.rest` is the pose in the file, and `m.clips` has all movements.
- `model.formed(m, pose, "smile", 0.6)` sets a form of the model, such as a smile. `m.forms` has their
  names.
- `bones.turned_in_whole(m.skeleton, pose.joints, bones.find(m.skeleton, "head")?, turn)` turns a joint, and
  `bones.reach` puts a hand or a foot at a place.
- With `solids.world`, put `solids.place(x, y, 0.0, high)` before `model.standing(m, 1.0)`.
- The file can have glTF 2.0 with colours, roughness, metal, normals, light, glass, and holes, as
  pictures in PNG, JPEG, or WebP. The colours of its corners count too, with their alpha. Compressed meshes (Draco,
  meshopt), KTX2 pictures, and any other extension that the file requires and `model.rift` does not read are an error
  that says so.
- `check` does not look for gaps in models, because their parts go into each other.

## People

A model of a person with bones, such as one from Mixamo, Meshy, or VRoid. Its joints can have the names that
these programs give them. The model stands with its arms out in the pose of its file.

```rift
const man = model.open("man.glb")?
const body = human.of(man, map_empty())?                           // finds the parts of the body
const walk = act.going(body, act.walk())                           // or act.run(), or a Gait of your own
const dance = capture.open("dance.bvh")?                           // motion capture
const danced = human.onto(human.of(dance, map_empty())?, dance.clips[0], body)

cut.scene(6.0, fn(t: F64) -> film.Frame {
  // Two people: one walks along z, and the other one stands, looks at the first, and waves.
  const there = film.point(0.0, 1.6, act.speed(body, act.walk()) * t)
  const one = model.solids(man, model.posed(man, walk, t), film.move(0.0, 0.0, there.z))
  const stands = act.gaze(body, act.standing(body, t, 1.0), film.minus(there, film.point(2.0, 0.0, 0.0)), 1.0)
  const two = model.solids(man, act.wave(body, stands, "right", t - 1.0, 3.0), film.move(2.0, 0.0, 0.0))
  return photo.frame(shot, list_concat(one, two))
})
```

- Move a body that walks by `act.speed` a second, and its feet stay where they stand. A `Gait` with more
  `steps` or `long` goes faster.
- `human.onto` works for a clip of another model too, such as a Mixamo dance on your own model. The feet stay
  on the floor when the legs have another length. Make it in `main`, because it takes a moment.
- `act.standing(body, time, seed)` breathes. Give each person another `seed`.
- `act.gaze` and `human.reach` take a point in the lengths of the model, before its place in the world.
- `act.talk(body, pose, line.words, time)` moves the hands and the head on the strong words of a line.
- `human.over(body, under, over, "spine", 1.0)` takes the body above the hips from another pose, such as a wave
  on a walk.
- A model with other names needs `human.of(m, map_set(map_empty(), "left arm", "Bone_17"))`, with one entry for each
  part that is missing. The error names them.

### Somebody who speaks

`figure.person` makes a person of 1.8 with a face, eyes, hands, and clothes. It takes some seconds, so call it once
in `main`. Everything above works for it.

```rift
const man = figure.person(figure.Look { ..figure.look(), top: film.hex("b8432f"), eyes: film.hex("3d6a8a") })
const body = human.of(man, map_empty())?
const line = script.spoken(told, "hello")?                          // see A film from a script

script.scene(line, 0.3, 0.3, fn(t: F64) -> film.Frame {
  const now = t - 0.3                                              // counts from the start of the line
  const hands = act.talk(body, act.standing(body, t, 1.0), line.words, now)
  const looks = mouth.feel(man, act.gaze(body, hands, film.point(0.0, 1.6, 3.0), 1.0), mouth.Mood.Smile, 0.4)
  const pose = mouth.blink(man, mouth.speak(man, looks, line.words, now, 1.0), t, 1.0)
  return photo.frame(shot, model.solids(man, pose, film.move(0.0, 0.0, 0.0)))
})
```

- `mouth.speak` works from the letters of English words. The voice can be any of those of `script.rift`, also a
  recording.
- It works for a model from a file when its forms have the names of ARKit (`jawOpen`), Oculus (`viseme_aa`), or VRM
  (`A`), or one that is called `mouthOpen`. A model without forms keeps its mouth closed.
- `mouth.feel` takes `Smile`, `Sad`, `Surprise`, `Angry`, or `Doubt`. Below 0.5 looks natural.
- Point the eyes at the camera with `act.gaze` when the person speaks to the viewer.
- There is one form of the person and of the hair. The colours can change.

## Sound

```rift
const sound = film.Sound {
  ..film.silence(),
  voices: [film.Voice { path: "voice.mp3", at: 0.3, level: 1.0 }],
  tracks: [film.track("music.mp3", 0.0, 1.0)],           // music, or the sound of a clip: path, start in the film, level
  hits: [film.effect("whoosh.mp3", 2.0, 0.5)],           // sound effects: path, start, level
  below: 18.0,                                           // decibels between the voices and the music while they speak
  loudness: Some(-14.0),                                 // LUFS of the whole film
}
```

The music and the other tracks get less loud while a voice speaks. The `hits` do not. At a level of 1
an effect is as loud as the voices, so 0.3 to 0.6 is right for most.

The film gets the loudness and the distance by itself, so the levels matter only between voices. Do
not change the levels of the files first. `film.Track { ..track, from: 8.0, seconds: 5.0 }` takes a
part of a file, and `level: fn(t: F64) -> F64 { ... }` a level that changes with the time of the film,
such as a fade at the end.

For a voice that is already a file, cut on its words: `script.Speaker.Recording` finds their times
(see A film from a script).

### Music with real instruments

`band.rift` plays the recordings of a SoundFont file (`.sf2`): pianos, strings, horns, guitars, drums, and the other
instruments of General MIDI. The file is not in this repository.
[MuseScore_General.sf2](https://ftp.osuosl.org/pub/musescore/soundfont/MuseScore_General/) is free (MIT licence, 215 MB).
Set `RIFT_FILM_SOUNDFONT` to its path.

```rift
const font = band.ready()?                               // or band.open("/path/of/a.sf2")?
const music = band.theme(font, cut.seconds(scenes), 112.0, cut.cuts(scenes))?
const sound = film.Sound { ..film.silence(), music: fn() -> List<F64> { return music } }
```

`band.theme` starts with a piano, and more instruments come in with each cut. For music of your own, write the parts:

```rift
const music = band.song(font, 96.0, [
  band.at_beat(band.part("Grand Piano", "[D3 F#4 A4]:2 [C#3 E4 A4]:2 [B2 D4 F#4]:2 [G2 D4 G4]:2", 0.6), 0.0, 4),
  band.at_beat(band.part("Cello", "D3:4 A2:4", 0.7), 8.0, 3),
  band.at_beat(band.drum("Standard", "kick", "X.....x.X.......", 0.8), 16.0, 4),
  band.at_beat(band.drum("Standard", "hat", "x.o.x.o.x.o.x.o.", 0.5), 16.0, 4),
], 20.0)?
```

- In a tune, `C4` is the middle C for one beat, `F#3:0.5` is half a beat, keys in brackets sound together, and `-` is
  a rest. `|` can stand between bars.
- In a drum pattern each mark is a quarter of a beat: `X` strong, `x` normal, `o` soft, `.` nothing.
- The last number of a part is how hard it is played, 0 to 1. A soft note has another tone too. `band.at_beat(part,
  from, times)` says at which beat it starts and how many times it plays.
- A name can be a part of the name in the file. A wrong one is an error that lists all names.
- Work the music out once in `main`, as above, and not in the function of the sound.

### Cuts on the beats of a track

`beats.rift` finds the beats of finished music, and moves the cuts to them.

```rift
const track = "/Users/me/ad/music.mp3"
const heard = beats.hear(studio.sound(track)?)?          // hear_at(sound, 128.0) when you know the tempo
const scenes = beats.onto(planned, heard.bars)           // or heard.beats, for fast films
const sound = film.Sound { ..film.silence(), tracks: [film.track(track, 0.0, 1.0)] }
```

- `heard.bars` has the first beat of each bar. It is a guess from the low sounds. When the cuts feel late or early by
  a beat, use `heard.beats`.
- A quiet start without a rhythm has no beats.
- `beats.onto` leaves the length of a scene that would get shorter than half of it, or than its two changes.
- `beats.level(heard.low, t)` goes from 0 to 1 with the bass at a time, for a picture that moves with it. `middle` and
  `high` are for voices and cymbals.
- Scenes made by `script.scene` are as long as their lines. A scene that is moved to an earlier beat can cut its line
  off, so give them some seconds more first.

## A film from a script

Write what is said. The voice, the lengths of the scenes, and the captions follow from it. `told.rift`
is a complete example.

```rift
const told = script.tell("/Users/me/ad/voices", script.Speaker.Mac("Samantha"), [
  script.line("price", "It costs {$5|five dollars} *a month.*"),
  script.line("end", "Try it today."),
])?
const price = script.spoken(told, "price")?                  // the line with this name
const drop = script.at_word(price, "month")?                 // when a word is said, from the start of the line
const look = captions.style(heavy, 96.0, 900.0)              // the font, the size, the widest line
const first = script.scene(price, 0.2, 0.3, fn(t: F64) -> film.Frame {
  return film.frame(color, list_concat(layers, captions.shown(look, price, -300.0, t - 0.2)))
})
```

- `script.scene(line, before, after, draw)` is as long as its line and has its voice, so the film needs
  no `voices`. The line starts at `before`, so take it from `t` for the words.
- `{shown|said}` is written one way and said another way. Words between `*` get the strong colour.
- `Speaker.Mac("Samantha")` is quick and good for a draft. `script.qwen("Female, about 30, calm and
  warm, ...")` is a model that runs on a Mac with an Apple chip. `speakers/qwen.py` says what to
  install, and `RIFT_SPEAKER_PYTHON` names the Python that has it. It reads the script three times
  and keeps the reading with the most words right. `Speaker.Model(script.Model { ..m, take: 3 })`
  makes other readings.
- `Speaker.Recording(script.Recording { program, path })` listens to a recording of the lines in
  their order.
- A reading is kept in its folder until the words, the voice, the style, or the models in
  `RIFT_SPEAKER_VOICE` and `RIFT_SPEAKER_EARS` change. A change of `shown` or of `*` needs no new
  reading, but other words together, such as `a {BC|b c}` in place of `{AB|a b} c`, do.
- `told.doubts` lists the lines in which a word was heard as another one. Listen to those.

## Rift

- `const` for what stays, `var` for what changes. No constants outside functions.
- `F64` numbers have a point: `1.0`. `f64_of_int(n)` and `int_of_f64(x)` change them. No `-x` for a
  name: write `0.0 - x`.
- `if a { b } else { c }` is a value. A list is `[1.0, 2.0]`, `list_concat(a, b)`, `list_push(a, x)`,
  `list_map(a, fn(x: F64) -> F64 { return x * 2.0 })`.
- A record with changes: `reel.Shot { ..s, from: 1.1 }`. An empty list needs a type:
  `const none: List<film.Layer> = []`.
- `f(x)?` gives the error of `f` back. `main` needs `effects { ffi, fs, io, clock, env }`.
- A name cannot hide another one, also not that of a module.
