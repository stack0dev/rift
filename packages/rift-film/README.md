# `rift-film`

Films as Rift programs. A film is a function from a time to a frame, so any moment can be drawn
alone and a film renders to the same frames each time. The GPU draws the frames with Metal, and
AVFoundation writes the MP4 file. It needs a Mac whose GPU can trace rays, and nothing else.

`GUIDE.md` is a short guide to a film of footage, text, and sound, such as an ad, and `spot.rift` is
a small one to copy.

`launch.rift` is the launch film of Rift: eleven scenes with music, in 49 lines. `epic.rift` is one
of 88 seconds in the style of the 1980s, with recordings of apps, and `neon.rift` and `synth.rift`
have its look and its music for other films. `glow.rift` is a film
of 20 seconds that draws its own scenes with the parts under "Drawing" below.

```rift
const faces = scene.faces("packages/rift-film/fonts")?
const theme = scene.dark(1920, 1080, faces, film.hex("ff5a36"))
const scenes = [
  scene.say(theme, 3.0, "Agents write|*the code now.*"),
  scene.stat(theme, 3.0, "", 85.0, 0, " ms", "to check 100,000 definitions"),
  scene.solid_word(theme, 4.0, "RIFT", "A programming language", [film.plastic(theme.accent, 0.16)]),
]
const music = fn() -> List<F64> { return score.theme(cut.seconds(scenes), 120.0, cut.cuts(scenes)) }
const sound = film.Sound { ..film.silence(), music: music }
return desk.run(program_args(), cut.film_of(1920, 1080, 30, scenes, sound), faces)
```

`desk.run` gives each film the same commands. `film.sh FILE.rift COMMAND` builds the library, checks
the film, and runs a command. By hand, from the root of the repository:

```sh
export RIFT=target/release/rift
sh packages/rift-native/build.sh
export DYLD_LIBRARY_PATH="$PWD/target/rift-native"
film="run --entry launch.main packages/rift-ui packages/rift-native packages/rift-film --"

$RIFT $film sheet /tmp/sheet.png 24    # 24 moments in one picture, to look at a whole film
$RIFT $film check                      # clips that stutter or shake, text that is covered or hard to read, and the levels of the sound
$RIFT $film still 4.8 /tmp/still.png   # one frame
$RIFT $film play                       # a window: space, the arrows, and a bar to go to a time
$RIFT $film render /tmp/film.mp4 draft # one step for each frame
$RIFT $film render /tmp/film.mp4       # full quality
$RIFT $film render /tmp/small.mp4 small # 720 pixels on the short side, to send to a phone
$RIFT $film render /tmp/tall.mp4 tall  # `launch.rift` also makes a film for phones

sh packages/rift-film/test.sh          # opens no window
```

`render` keeps the parts of a film in `film.mp4.pieces`, next to the film. After an edit it draws
only the parts that changed, and joins them with the others without a new encoding. A part is some
frames, up to one second, from the start of a scene. It is used again when its layers, its files,
and its fonts have the same content, also when its scene moves in the film. A change of the sound
draws nothing. An ad of 20 seconds with 1080 by 1920 pixels takes 8.4 seconds on an M3 Ultra,
1.9 seconds after another clip in a scene of one second, and 2.5 seconds after another line in a
scene of three. The folder can be removed at any time.

## Modules

- `scene.rift` has ready-made scenes, which fit wide, square, and tall films: `title`, `say`,
  `stat`, `points`, `bars`, `shot` (a picture or a screen recording in a window), `phones`, `code`,
  and `solid_word`. `scene.dark` and `scene.light` set the colours.
- `reel.rift` has parts for films of footage, such as ads: clips and photos over the whole stage with
  a slow zoom, dark sides under text, large lines at the left or in the middle, and a button.
- `clips.rift` reads facts from video files before the film. Its shots run without a frame that
  repeats, and `clips.steady` holds a shot against a camera that shakes. `review.rift` is the `check`
  command.
- `track.rift` follows a sign, a floor, or a face in a clip, and pins layers, labels, and solids to it.
- `settings.rift` lets the command line change a film: `--set 'price=$9'`. `flashes.rift` finds flashes
  that can cause a seizure, for the `check` command.
- `cut.rift` puts scenes one after the other. A scene comes in with `Cut`, `Fade`, `Push`, `Lift`,
  or `Dive`.
- `script.rift` makes a film from a script. A voice reads the lines, and each scene gets the length of
  its line and the time of each word. `captions.rift` shows the words as they are said. The voice is
  one of the Mac, a program such as `speakers/qwen.py`, or a recording. `told.rift` is an example.
- `words.rift` sets lines of text and brings them in by letter or by word. `motion.rift` has the
  curves of movement.
- `film.rift` has the parts of a frame: letters, boxes, pictures, solids, lamps, the camera, and
  materials, such as glass, wax, wood, marble, brushed metal, worn paint, and a picture on a solid. The short
  side of the stage is 1080 units, its middle is at 0, 0, and y goes up.
- `solids.rift` puts solid letters and things over the layers of a frame, in the lengths of the stage.
- `photo.rift` puts things in a photo studio: paper, lamps, and a camera that has them in its view.
- `model.rift` reads GLB and glTF files: meshes, pictures, bones, forms, and movements. `bones.rift` has the
  joints of a skeleton, and puts a hand or a foot at a place.
- `human.rift` finds the parts of a body in the joints of a model, and puts the movement of one body on another.
  `capture.rift` reads motion capture from BVH files. `act.rift` makes people walk, run, stand, wave, look at a
  point, and move their hands while they speak. `mouth.rift` moves the lips with the words of a script, and
  blinks. `figure.rift` makes a person, so a film needs no model.
- `pen.rift` makes paths: lines, arcs, curves, letters, and the `d` of an SVG path. `svg.rift` reads
  whole SVG files, such as icons.
- `fall.rift` works out how things fall, bounce, and push each other.
- `cloth.rift` moves flags, sheets, capes, and skirts: they hang, blow in the wind, and lie on things and people.
- `liquid.rift` moves water, milk, paint, and honey: they pour, splash, fill a glass, and flow around things.
- `synth.rift` makes music with the synthesizers and drums of the 1980s. A list says how much plays
  from which time on.
- `neon.rift` draws chrome letters, a neon grid, a striped sun, and the faults of a video tape.
- `band.rift` makes music with recordings of real instruments, from a SoundFont file that you have. Tunes, chords, and
  drums are short texts. `beats.rift` finds the tempo and the beats of finished music, and moves cuts to them.
- `score.rift` makes the music from the times of the cuts. A `film.Track` is music or another sound
  from a file, or the sound of a video, with a level that can change. A `film.Voice` is a sound file
  with a start time, and the rest is less loud under it. The film gets a loudness of -14 LUFS by
  ITU-R BS.1770, with its highest level under -1.5 dB, unless `film.Sound` has other numbers.
- `studio.rift` draws frames and writes files. `letters.rift` and `form.rift` read the fonts and
  make the solid letters.
- `carve.rift` makes solids from paths and from other solids: raised, turned, joined, and cut, with
  round seams. `measure.rift` finds their sizes, pieces, holes, and gaps, for the `check` and `solids`
  commands.

## Footage

A picture or a video fills its box and keeps its form. `focus_x` and `focus_y` are the place in it
that is in the middle of the box, as far as its edges let it. A frame can show one video at more than one
time, and a video or a photo that a phone took on its side stands upright.

```rift
const clip = film.Picture { ..film.picture("walk.mp4", t, 1080.0, 1920.0), focus_x: 0.2, zoom: 1.0 + t * 0.02 }
film.shown(film.Picture { ..clip, grade: film.Grade { saturation: 0.8, contrast: 1.1, brightness: 1.0, warmth: 0.2 } })
film.blurred(layers, 20.0)                                        // out of focus
film.shadow(letters, 6.0, 30.0, 0.8)                              // under the letters
reel.footage(stage, clips.steady(clip, clips.shot(clip, 2.0, 3.0, 1.0, 30), stage)?, t) // even and steady
reel.footage(stage, reel.shot("walk.mp4", 3.0), t)                // the whole stage, with a slow zoom
reel.block(face, [reel.line("SLEEP", 140.0, white, 0.1), reel.line("BETTER", 140.0, blue, 0.4)], 800.0, 700.0, t).layers
```

## Drawing

```rift
const icon = svg.read("rocket.svg", theme.ink)?                   // a list of layers, 1 unit high
film.moved(svg.drawn(icon, t / 1.5), film.spot(-400.0, 0.0, 300.0)) // the icon draws itself
film.stroke(pen.svg("M0 0C100 200 300 200 400 0")?, t, 6.0, theme.accent)
film.fill(pen.regular(6, 120.0), theme.accent)
film.masked([picture], words.line(style, "RIFT", 0.0, 0.0, 0.5))  // a picture inside letters
words.around(letters, theme.heavy, 3.0, theme.accent)             // a line around letters
film.warped(layers, film.Warp.Ripple(3.0, 40.0, t, 0.01))         // also Arch and Tear
film.warped(layers, film.Warp.Water(film.calm_water(t)))         // under y = 0 the water shows what stands on it
film.sparks(film.burst(2000, 900.0, 7), t, place, color, color_to) // also embers
```

`fall.run` works out a movement once, before the film. Each frame then asks for a place, so a film
can show it slowly or backwards:

```rift
const track = fall.run([fall.floor(-400.0), fall.disc(60.0, 0.0, 300.0), fall.block(200.0, 90.0, 0.0, -355.0)], 3000.0, 4.0)
film.moved(ball, fall.place(track, 1, t))
```

A scene can have noises at its own times. `fall.sounds` makes one for each hit:

```rift
cut.sounding(shown, [film.cue(film.Noise.Whoosh(0.5), 0.8, 0.5), film.cue(film.Noise.Boom, 0.8, 0.9)])
cut.sounding(shown, fall.sounds(track, 0.0, 0.9))
```

A frame can have 64 groups (`masked`, `warped`, `around`, `blurred`, `shadow`, or `grouped`). The
mask of a group counts as one more, and so does its blur. A layer can have 1,000,000 sparks. The SVG
reader has no text, gradients, clips, or `use`. A file with one of them is an error.

A frame of full quality is the mean of 16 moments, which gives the motion blur. Solids are lit with
64 paths of light for each pixel, then a filter removes the noise that is left. Only the parts of a
frame that a solid can reach are worked out, so small solids are cheaper than large ones.

The fonts are Inter, JetBrains Mono, Exo 2,
Press Start 2P, VT323, and Mr Dafoe. Their licences are next to them in `fonts/`.
