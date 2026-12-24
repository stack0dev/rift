# `rift-native`

A window, input, and GPU drawing for macOS and iOS, for packages that draw their own content. It opens
a window, draws boxes, shadows, lines, glyphs, and 3D meshes with Metal, and draws the same
frames with no window. It has no layout and no components. `packages/rift-ui-native` uses it to
draw `rift-ui`, and `packages/rift-engine-native` to draw `rift-engine`.

- `paint.rift` makes a frame: a list of quads. A quad is a box with a fill, a border, round
  corners, and a clip, or a shadow, a line, or a glyph.
- `mesh.rift` keeps triangle meshes on the GPU and draws a scene of them with a camera, a light,
  fog, and a sky. The scene is a picture that `paint.picture` puts in a frame, with a clip and
  round corners, under or over other quads.
- `window.rift` opens the window, waits for the next frame with its events, and shows a frame.
  `render`, `pixels`, and `write_png` do the same with no window. `atlas_reset` and
  `atlas_write` fill the texture that glyphs come from. `text_input` connects an input method,
  and the module also has the menu bar, the clipboard, the shape of the pointer, and `save`,
  which replaces a file in one step. `secret`, `set_secret`, and `remove_secret` use the keychain,
  and `open_url` opens an address in the app that the user chose.
- `shim/rift_native.h` is the platform interface. `shim/rift_native_macos.m` implements it for
  macOS 14 or later, and `shim/rift_native_ios.m` for iOS 16 or later. Both include
  `shim/rift_native_apple.h`, which has the drawing and the event loop.
- `web/gpu.mjs` draws the quads of a frame with WebGPU, for a program built with `rift build
  --wasm --js`. It gives the functions of `rift_native.h` that draw: `rn_submit`, `rn_atlas_reset`,
  `rn_atlas_write`, `rn_mesh`, `rn_mesh_free`, `rn_scene`, and `rn_error`, and those for text in
  the fonts of the system: `rn_text_width`, `rn_draw_text`, and `rn_atlas_write_text`. When the
  browser loses the device, it makes a new one.

AppKit keeps control of the main thread while the user resizes a window or has a menu open.
The shim runs the event loop on a stack of its own, so the app continues to draw then.

## iOS

`build_ios.sh` makes an app for the simulator, or for a device with `--device`. iOS does not let an
app run machine code that it makes, so the script compiles the program ahead of time with
`rift build --emit-c`, and links the shim into the app. The app for a device has no signature. An app
in the simulator gets an identity in the program itself, without which it has no keychain.

The same program runs on both systems. What differs on iOS:

- The window has the size of the screen. `Tick.insets` are the parts that the system covers: the
  status bar, the round corners, and the keyboard.
- A tap is a press and a release. A finger that moves scrolls. A finger that stays for 0.35
  seconds and then moves drags, and then a menu offers to cut, copy, and paste.
- `Background` tells that the user left the app. The system can stop the app after that, so save
  the state before the next call of `next`.
- A menu item with a shortcut works with a keyboard that has keys. There is no menu bar.
- VoiceOver does not read the content.

## Commands

Run these from the root of the repository:

```sh
sh packages/rift-native/test.sh         # opens no window
sh packages/rift-native/test_window.sh  # opens windows for a few seconds

export DYLD_LIBRARY_PATH="$PWD/target/rift-native"
rift run --entry bench.main packages/rift-native                   # frame times
rift run --entry bench.image packages/rift-native -- /tmp/sheet.png
```

## Code from others

The smoke, the light inside solids, and the hair of `shim/film_shader.h` are ported from
[Retina](https://github.com/BenGFly/retina), under this licence:

```
MIT License

Copyright (c) 2026 BenGFly

Permission is hereby granted, free of charge, to any person obtaining a copy
of this software and associated documentation files (the "Software"), to deal
in the Software without restriction, including without limitation the rights
to use, copy, modify, merge, publish, distribute, sublicense, and/or sell
copies of the Software, and to permit persons to whom the Software is
furnished to do so, subject to the following conditions:

The above copyright notice and this permission notice shall be included in all
copies or substantial portions of the Software.

THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR
IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY,
FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE
AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER
LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM,
OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE
SOFTWARE.
```
