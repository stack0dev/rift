# Rift for VS Code and Grok Build

Open a Rift project folder in either editor. Open a `.rift` file to start the language server. Each workspace folder uses its own server.

## Install from a checkout

Build Rift with `cargo build --release` in the repository root. Put the resulting `rift` executable on your PATH, or set its absolute path in the editor settings.

```json
{
  "rift.serverPath": "/absolute/path/to/rift/target/release/rift"
}
```

For a local install on macOS or Linux, run **Developer: Open Extensions Folder** in the editor. From the repository root, create a link in that folder.

```sh
ln -s "$PWD/editors/vscode" "/absolute/path/to/extensions/stack0dev.rift-lang-0.1.0"
```

For a VSIX install, run the following commands from the repository root with the VS Code packaging tool (`vsce`) on your PATH.

```sh
cd editors/vscode
vsce package --no-dependencies
```

In VS Code or Grok Build, run **Extensions: Install from VSIX...** and select the generated file. Reload the editor window after installation or a change to `rift.serverPath`.

## Use the editor

Hover over a name to see its type or signature. Use **Go to Definition** to open its declaration. Open **Problems** to see diagnostics as you type. Select **Quick Fix** on a diagnostic to apply a repair. Use **Format Document** to format the file. Open **Outline** to see its definitions.
