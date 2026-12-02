# Notes UI

The Notes server and the browser use the same `validate_note` function. The server calls it before the SQLite insert. The browser calls the WASM export as the user edits the form. The title limit counts Unicode characters after trimming whitespace. The body limit counts all characters.

Run these commands from the repository root. Use Bun, TypeScript, and a release build of Rift. The setup copies the Notes project into a temporary directory.

```sh
repo=$PWD
ui=$repo/packages/rift-react-examples/notes-ui
rift=$repo/target/release/rift
work=$(mktemp -d)
mkdir "$work/server" "$work/browser"
cp "$repo"/packages/rift-web-examples/notes/*.rift "$ui/validate.rift" "$work/server/"
cd "$work/server"
patch -i "$ui/notes.patch"
"$rift" pkg init
"$rift" pkg add rift-web "$repo/packages/rift-web"
NOTES_SECRET=local-test-key "$rift" run . &
notes_pid=$!
```

Build the browser bundle in the same shell. These install commands need a package cache or registry access.

```sh
cd "$repo/packages/rift-react"
npm install --no-package-lock
npm pack --pack-destination "$work"
cd "$work/browser"
bun init -y --minimal
bun add "$work/rift-react-0.1.0.tgz" react react-dom
cp "$ui/NotesIsland.tsx" "$ui/dev.ts" .
"$rift" build --wasm --js "$ui/validate.rift" -o validate.wasm
cp validate.d.ts validate.d.mts
bun build NotesIsland.tsx --target browser --outfile notes.js
export NOTES_TOKEN='WyJ1c2VyIiwiYWNtZSIsIndyaXRlciIsNDEwMjQ0NDgwMDAwMF0.MntdPuWxj1-dJzLo_AyewE8QBmGyFryPMlctdWnVvUY'
bun dev.ts
```

Open `http://127.0.0.1:3000/`. Save a note. The action refreshes the list after the insert. The local proxy uses the test session for tenant `acme`. Set `UI_PORT` to use another proxy port. Stop the proxy with Ctrl+C. Run `kill "$notes_pid"` in the same shell to stop Notes.

Run `cargo test --release --test rift_react` from the repository root for the offline test. It builds the validator, starts the patched Notes server, and tests the bridge on loopback.
