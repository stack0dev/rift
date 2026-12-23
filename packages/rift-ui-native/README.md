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

## Jobs

A job is work that runs beside the window, such as a download, while the user goes on with the app.
`update` starts one with the command `app.Command.Start(id, request)` and gets its events:

```rift
function update(state: State, event: app.UiEvent) -> app.Step<State> {
  match event {
    app.UiEvent.Click("load") => return app.step_with(state, app.Command.Start("page", state.url))
    app.UiEvent.Click("stop") => return app.step_with(state, app.Command.Stop("page"))
    app.UiEvent.Progress("page", text) => return app.pure_step(State { ..state, status: text })
    app.UiEvent.Done("page", Ok(text)) => return app.pure_step(State { ..state, page: text })
    app.UiEvent.Done("page", Err(error)) => return app.pure_step(State { ..state, status: error })
    _ => return app.pure_step(state)
  }
}

function start(_id: Text, request: Text, progress: Channel<Text>) -> Task<Result<Text, Text>>
effects { net }
{
  return spawn load(request, progress)
}
```

`desktop.run_app_with_jobs(desktop, first, start)` opens the window. `load` is a function of the
app that sends texts on `progress` and returns the result.

- A job with the id of one that runs takes its place. The app gets no events from a job after it
  stopped the job or started another with its id.
- When the window closes, the jobs are cancelled and the app waits until they ended. A C function
  that a job calls runs to its end first.
- A run-time error in a job ends the app with that error within a second.
- Jobs go on while the window is hidden. iOS stops the whole app soon after the user leaves it.
- With `--tasks 1` a job runs only when the window has nothing to do.
- A job loads pages over HTTPS with `web_client.get` or `web_client.request`: add
  `packages/rift-web/web_client.rift` to the files of the app. macOS and iOS need no other library
  for it. `tests/tls/app_https.rift` is an example.

In a web page `runApp` takes `jobs`, a JavaScript function that does the work of a job:
`(id, request, { progress, signal }) => fetch(request, { signal }).then((r) => r.text())`.
`page.opening` runs a command when the page opens.

In a headless session `answer_job` gives the events of a job, so a test needs no network.

## Text

Text inputs have a caret, a selection, undo, the clipboard, and input methods. A
`node.surface` shows a part of large content: the app keeps the scroll offset and gives only the
elements that show. `packages/rift-sheet` is a spreadsheet made with one.

A `node.text_area` has several lines and grows up to a limit. With `sends`, Return is an event for the
app and Shift and Return makes a line. A `node.secret_input` shows dots, and gives its text to no
clipboard.

The font of the system does not have every character. The system draws a word with one that is missing,
such as an emoji or a word in Chinese or Arabic, and the atlas keeps it like a glyph. A line with
both a right-to-left and a left-to-right script goes from left to right.

A click on a link opens `http`, `https`, and `mailto` addresses in the app that the user chose.

`node.feed` is a long list, such as the messages of a chat. It measures an entry again only when its
revision changes, and makes elements only for the entries that show. It stays at its end while
entries come, until the user scrolls up. `app.Command.ShowEnd` goes back to the end.
`packages/rift-chat` is a chat app made with it.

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
RIFT=target/release/rift sh packages/rift-ui-native/test_window.sh  # runs jobs and HTTPS beside a window
RIFT=target/release/rift sh packages/rift-ui-native/test_ios.sh  # the same in an iOS simulator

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
