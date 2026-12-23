# `rift-film`

Films as Rift programs. A film is a function from a time to a frame, so any moment can be drawn
alone and a film renders to the same frames each time. The GPU draws the frames with Metal, and
AVFoundation writes the MP4 file. It needs a Mac whose GPU can trace rays, and nothing else.

`launch.rift` is the launch film of Rift: eleven scenes with music, in 49 lines.

```rift
const faces = scene.faces("packages/rift-film/fonts")?
const theme = scene.dark(1920, 1080, faces, film.hex("ff5a36"))
const scenes = [
  scene.say(theme, 3.0, "Agents write|*the code now.*"),
  scene.stat(theme, 3.0, "", 85.0, 0, " ms", "to check 100,000 definitions"),
  scene.solid_word(theme, 4.0, "RIFT", "A programming language", [film.plastic(theme.accent, 0.16)]),
]
const music = fn() -> List<F64> { return score.theme(cut.seconds(scenes), 120.0, cut.cuts(scenes)) }
const sound = film.Sound { music: music, voices: [] }
return desk.run(program_args(), cut.film_of(1920, 1080, 30, scenes, sound), faces)
```

`desk.run` gives each film the same commands. Run these from the root of the repository:

```sh
export RIFT=target/release/rift
sh packages/rift-native/build.sh
export DYLD_LIBRARY_PATH="$PWD/target/rift-native"
film="run --entry launch.main packages/rift-ui packages/rift-native packages/rift-film --"

$RIFT $film sheet /tmp/sheet.png 24    # 24 moments in one picture, to look at a whole film
$RIFT $film still 4.8 /tmp/still.png   # one frame
$RIFT $film play                       # a window: space, the arrows, and a bar to go to a time
$RIFT $film render /tmp/film.mp4 draft # one step for each frame
$RIFT $film render /tmp/film.mp4       # full quality
$RIFT $film render /tmp/small.mp4 small # 720 pixels on the short side, to send to a phone
$RIFT $film render /tmp/tall.mp4 tall  # `launch.rift` also makes a film for phones

sh packages/rift-film/test.sh          # opens no window
```

## Modules

- `scene.rift` has ready-made scenes, which fit wide, square, and tall films: `title`, `say`,
  `stat`, `points`, `bars`, `shot` (a picture or a screen recording in a window), `phones`, `code`,
  and `solid_word`. `scene.dark` and `scene.light` set the colours.
- `cut.rift` puts scenes one after the other. A scene comes in with `Cut`, `Fade`, `Push`, `Lift`,
  or `Dive`.
- `words.rift` sets lines of text and brings them in by letter or by word. `motion.rift` has the
  curves of movement.
- `film.rift` has the parts of a frame: letters, boxes, pictures, solids, lamps, materials, and the
  camera. The short side of the stage is 1080 units, its middle is at 0, 0, and y goes up.
- `score.rift` makes the music from the times of the cuts. A `film.Voice` is a sound file with a
  start time, and the music is less loud under it.
- `studio.rift` draws frames and writes files. `letters.rift` and `form.rift` read the fonts and
  make the solid letters.

A frame of full quality is the mean of 16 moments, which gives the motion blur. Solids are lit with
128 paths of light for each pixel, then a filter removes the noise that is left.

The fonts are Inter and JetBrains Mono. Their licences are next to them in `fonts/`.
