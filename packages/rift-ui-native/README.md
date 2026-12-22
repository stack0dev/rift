# `rift-ui-native`

Runs a `rift-ui` app in a macOS window, or on iOS, and draws it on the GPU with `rift-native`.

- `gpu.rift` turns a `display.DisplayList` into quads, and keeps the glyphs in an atlas.
- `desktop.rift` opens the window and gives its events to the app. `run_window` takes the same
  `update` and `view` as a headless session.
- `check_gpu.rift` compares every pixel with the CPU renderer, `rift-ui/preview.rift`. The
  largest difference allowed is 2 of 255.
- `gallery.rift` is a page with every component, in the light and the dark theme.
- `bench_ui.rift` measures each step from a tree to pixels.

`desktop.run_app` takes a `Desktop`, which adds to `run_window`:

- `menus` gives the menu bar for a state. An item with the id of an action clicks that action,
  and `key_item` presses a key.
- `theme` is light, dark, or the appearance of the system.
- `full_size_content` lets the app draw the title bar, 48 points high. An empty part of it moves
  the window.
- `file` saves the state: 600 ms after a change, when the window closes, and when the user leaves
  an app on iOS.

On iOS the app is inside of the parts that the system covers. `packages/rift-native/build_ios.sh`
makes the app.

Text inputs have a caret, a selection, undo, the clipboard, and input methods. A
`node.surface` shows a part of large content: the app keeps the scroll offset and gives only the
elements that show. `packages/rift-sheet` is a spreadsheet made with one.

## In the browser

`web/page.mjs` runs an app whose normal elements are HTML and whose surfaces are drawn with
WebGPU on a canvas. `page.rift` has the state of such a page. The app exports the functions that
`page.mjs` calls: `packages/rift-sheet/sheet_page.rift` is an example, and
`packages/rift-sheet/web/index.html` starts it. The page gets the mouse, touch, the wheel, the
keyboard, input methods, and the clipboard. It saves the state in IndexedDB 600 ms after a change
and when the user hides the page.

A canvas draws only the characters that its font has. Others show as boxes, as in a macOS window.

## Commands

Run these from the root of the repository:

```sh
RIFT=target/release/rift sh packages/rift-ui-native/test.sh  # opens no window

export DYLD_LIBRARY_PATH="$PWD/target/rift-native"
packages="packages/rift-ui packages/rift-native packages/rift-ui-native"
rift run --entry desktop.main $packages     # the Tasks demo in a window
rift run --entry gallery.main $packages     # every component in a window
rift run --entry gallery.main $packages -- dark
mkdir -p gallery
rift run --entry gallery.images $packages -- gallery  # writes PNG files, no window
rift run --entry bench_ui.main $packages    # no window
rift run --entry bench_ui.scroll $packages  # scrolls in a window for a few seconds
```
