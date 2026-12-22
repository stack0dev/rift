# `rift-engine-native`

Runs a `rift-engine` world in a macOS window or a web page and draws it on the GPU with
`rift-native`.

- `stage.rift` draws a world into a frame: the solids with `rift-native/mesh.rift`, then the
  colliders and the panels as quads. The frame can hold other quads too.
- `play.rift` is the game loop. A step of the world is always 16 ms, and a frame shows the world
  between the last two steps, so the game is the same at each rate of the display. `play.run`
  takes any world.
- `check_stage.rift` compares the GPU with the CPU renderer, `rift-engine/render3d.rift`. Both
  draw the same list of solids. The GPU smooths edges, so each of its pixels has to be between
  the colours that the CPU finds in it with up to 64 samples.
- `bench_stage.rift` measures a frame.

Run these from the root of the repository:

```sh
RIFT=target/release/rift sh packages/rift-engine-native/test.sh         # opens no window
RIFT=target/release/rift sh packages/rift-engine-native/test_window.sh  # plays for about a second

export DYLD_LIBRARY_PATH="$PWD/target/rift-native"
packages="packages/rift-engine packages/rift-native packages/rift-engine-native"
rift run --entry play.main $packages          # the game
mkdir -p pictures
rift run --entry check_stage.images $packages -- pictures  # writes PNG files, no window
rift run --entry bench_stage.main $packages   # no window
rift run --entry bench_stage.live $packages   # plays in a window for a few seconds
```

## In the browser

`build_web.sh` writes a folder that any web server can give out:

```sh
RIFT=target/release/rift sh packages/rift-engine-native/build_web.sh target/runner-web
python3 -m http.server 8000 --bind 127.0.0.1 --directory target/runner-web
```

Open `http://127.0.0.1:8000`. The browser must have WebGPU, and the page must come from `https`
or from this computer. `play_page.rift` has the functions that the page calls, and `web/play.mjs`
has the loop, the keyboard, and the controls for a finger.

`test_web.sh` builds the page and plays the game in Node.js, with a limit on the memory. It also
writes `check.html` in the folder. Open that page to compare the pixels of WebGPU with those of
Metal.

## Keys

W, A, S, D or the arrows move, the space bar jumps, and Shift dashes. C shows the colliders, R
starts again, and Escape quits.
