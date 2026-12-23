# `rift-sheet`

A spreadsheet app for macOS, iOS, and the browser, written in Rift with `rift-ui` and drawn on the
GPU by `rift-ui-native`.

- `formula.rift` reads and evaluates a formula. The functions are ABS, AND, AVERAGE, CONCAT,
  COUNT, COUNTA, EXP, IF, IFERROR, INT, ISBLANK, LEN, LOWER, MAX, MIN, MOD, NOT, OR, ROUND, SQRT,
  SUM, TRIM, and UPPER.
- `grid.rift` holds the cells of a sheet. A change calculates only the formulas that depend on it.
- `geometry.rift` has the places of rows and columns.
- `sheet_app.rift` is the state and what each event does. `sheet_view.rift` gives the elements
  that show.
- `sheet_file.rift` reads and writes the sheets as JSON.
- `sheet_page.rift` has the functions that the web page calls, and `web/` has the page.
- `sheets.rift` opens the window. `sheet_session.rift` has sessions of a user as examples.

A sheet has at most 100,000 rows and 702 columns. A `$` in a
reference keeps its row or its column when the formula is copied. There are no dates, no sorting,
and no way to insert or delete rows and columns.

Keys, in addition to those of a text input:

| Key | What it does |
| --- | --- |
| Arrow keys, Tab | Moves the active cell. With Shift, the arrow keys extend the selection. |
| Command and an arrow key | Goes to the end of the filled cells. |
| Return, or a double click | Edits the cell. |
| A character | Replaces the content of the cell. |
| An arrow key or a click after `=`, `(`, or an operator | Puts a reference in the formula. |
| Command+D | Copies the first row of the selection down. |
| Command+B | Makes the selection bold. |
| Command+N, Command+F | Adds a sheet, or finds one. |

Run these from the root of the repository:

```sh
RIFT=target/release/rift sh packages/rift-sheet/test.sh         # opens no window
RIFT=target/release/rift sh packages/rift-sheet/test_window.sh  # uses the app for a few seconds

export DYLD_LIBRARY_PATH="$PWD/target/rift-native"
packages="packages/rift-ui packages/rift-native packages/rift-ui-native packages/rift-sheet"
rift run --entry sheets.main $packages                 # the app
rift run --entry sheets.main $packages -- "$PWD/my.json"  # with another file
rift run --entry sheets.images $packages -- /tmp       # writes PNG files, no window
rift run --entry bench_sheet.main $packages            # frame times, no window
rift run --entry bench_grid.main $packages             # calculation times
```

The app saves to `~/Library/Application Support/Rift Sheets/sheets.json`.

## On an iPhone or an iPad

```sh
packages="packages/rift-ui packages/rift-native packages/rift-ui-native packages/rift-sheet"
RIFT=target/release/rift sh packages/rift-native/build_ios.sh Sheets com.example.sheets sheets.phone $packages
xcrun simctl install booted target/ios/Sheets.app
xcrun simctl launch booted com.example.sheets

RIFT=target/release/rift sh packages/rift-sheet/test_ios.sh  # starts it in a new simulator
```

A tap selects a cell, and two taps edit it. Hold a cell and move the finger to select more, and to
cut, copy, and paste. An app less than 600 points wide shows the sidebar and the grid one at a
time.

## In the browser

`build_web.sh` writes a folder that any web server can give out:

```sh
RIFT=target/release/rift sh packages/rift-sheet/build_web.sh target/sheets-web
python3 -m http.server 8000 --bind 127.0.0.1 --directory target/sheets-web
```

Open `http://127.0.0.1:8000`. The browser must have WebGPU, and the page must come from
`https` or from this computer. A browser without WebGPU shows a message. The sheets are in the
storage of the browser. One tab at a time can have them open.

`test_web.sh` builds the page and uses its functions in Node.js, with a limit on the memory. It
also writes `check.html` in the folder. Open that page to compare the pixels of WebGPU with
those of the CPU renderer, and to see that the browser draws emoji, Arabic, Hindi, and Chinese.
