# Making a film

This is all you need for a film of footage, photos, text, and sound, such as an ad. Copy `spot.rift`,
a complete ad of 6 seconds, give its module another name, and change it. The other files of the
package are only needed for more than this page has, such as solids, drawings, and particles
(`README.md`).

## Commands

```sh
sh packages/rift-film/film.sh ad.rift check                  # finds stutter, shakes, covered text, and the levels of the sound
sh packages/rift-film/film.sh ad.rift sheet sheet.png 24     # 24 moments in one picture
sh packages/rift-film/film.sh ad.rift still 4.8 still.png    # one frame, full size
sh packages/rift-film/film.sh ad.rift render ad.mp4          # the video; later only what changed is drawn again
sh packages/rift-film/film.sh ad.rift render s.mp4 small     # 720 pixels, for a phone
```

Each one checks the program first and prints its errors. An ad of 20 seconds renders in about 10
seconds, so look at a `sheet`, run `check`, and render. Give the program the whole paths of its media,
such as `/Users/me/ad/media/clip.mp4`.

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

## Movement

```rift
motion.part(t, start, length)                            // 0 to 1
motion.arrive(x)  motion.travel(x)  motion.mix(a, b, x)  // comes to rest; starts and ends softly; between a and b
film.faded(layers, motion.part(t, 0.5, 0.4))             // fades in
film.moved(layers, film.move(x, y, 0.0))                 // also film.spot(x, y, size)
film.box(x, y, wide, high, radius, color)                // x, y is its middle
```

## Sound

```rift
const sound = film.Sound {
  ..film.silence(),
  voices: [film.Voice { path: "voice.mp3", at: 0.3, level: 1.0 }],
  tracks: [film.track("music.mp3", 0.0, 1.0)],           // music, or the sound of a clip: path, start in the film, level
  below: 18.0,                                           // decibels between the voices and the music while they speak
  loudness: Some(-14.0),                                 // LUFS of the whole film
}
```

The film gets the loudness and the distance by itself, so the levels matter only between voices. Do
not change the levels of the files first. `film.Track { ..track, from: 8.0, seconds: 5.0 }` takes a
part of a file, and `level: fn(t: F64) -> F64 { ... }` a level that changes with the time of the film,
such as a fade at the end.

Cut on the words. Get their times from the brief or from `ffmpeg -i voice.mp3 -af
silencedetect=n=-35dB:d=0.15 -f null -`.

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
