#!/bin/sh
# Builds the spreadsheet for a web page. The argument is the folder that gets the files, which any
# web server can give out: sh packages/rift-sheet/build_web.sh target/sheets-web
set -eu
cd "$(dirname "$0")/../.."
rift=${RIFT:-rift}
out=${1:-target/sheets-web}
packages="packages/rift-ui packages/rift-native packages/rift-ui-native packages/rift-sheet"
mkdir -p "$out"
"$rift" build $packages --wasm --js --entry sheet_page -o "$out/sheets.wasm"
"$rift" run --entry web_style.print_styles packages/rift-ui > "$out/ui.css"
cat packages/rift-ui/runtime/ui.css >> "$out/ui.css"
cp packages/rift-ui/runtime/dom.mjs packages/rift-ui/runtime/jobs.mjs packages/rift-native/web/gpu.mjs packages/rift-ui-native/web/page.mjs "$out"
cp packages/rift-sheet/web/index.html packages/rift-sheet/web/geist.ttf packages/rift-sheet/web/geist-OFL.txt "$out"
