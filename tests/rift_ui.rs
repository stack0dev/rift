mod common;

use common::TestDir;
use std::path::Path;
use std::process::Command;

const PACKAGE: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/packages/rift-ui");

#[test]
fn rift_ui_checks_cleanly_and_installs_as_package() {
    let output = common::bounded("rift check rift-ui", || {
        Command::new(env!("CARGO_BIN_EXE_rift"))
            .args(["check", PACKAGE])
            .output()
            .unwrap()
    });
    let report = String::from_utf8(output.stdout).unwrap();
    assert!(
        output.status.success(),
        "{report}\n{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(report.contains("0 error(s), 0 lint(s), 0 of "), "{report}");
    assert!(report.contains("example(s) failed"), "{report}");
    assert!(report.contains(", 0 fail"), "{report}");

    // Verify rift.json installs cleanly via `rift pkg add` and compiles in a consumer app.
    let project = TestDir::new("rift-ui-pkg");
    let store = TestDir::new("rift-ui-store");
    let init = common::bounded("rift pkg init", || {
        Command::new(env!("CARGO_BIN_EXE_rift"))
            .args(["pkg", "init"])
            .env("RIFT_STORE_DIR", &store)
            .current_dir(&project)
            .output()
            .unwrap()
    });
    assert!(
        init.status.success(),
        "{}\n{}",
        String::from_utf8_lossy(&init.stdout),
        String::from_utf8_lossy(&init.stderr)
    );
    let add = common::bounded("rift pkg add rift-ui", || {
        Command::new(env!("CARGO_BIN_EXE_rift"))
            .args(["pkg", "add", "rift-ui", PACKAGE])
            .env("RIFT_STORE_DIR", &store)
            .current_dir(&project)
            .output()
            .unwrap()
    });
    assert!(
        add.status.success(),
        "{}\n{}",
        String::from_utf8_lossy(&add.stdout),
        String::from_utf8_lossy(&add.stderr)
    );

    std::fs::write(
        project.join("main.rift"),
        r#"module main

import node
import ssr
import style

function main() -> Unit
effects { io }
{
  const tree = node.card("hello", style.Space.Md, [
    node.heading("h", 1, "Installed"),
    node.button("b", "go", style.Tone.Primary, "Go", false),
  ])
  print(ssr.render_html(tree))
}
"#,
    )
    .unwrap();

    let run = common::bounded("rift run consumer rift-ui", || {
        Command::new(env!("CARGO_BIN_EXE_rift"))
            .args(["run", "."])
            .env("RIFT_STORE_DIR", &store)
            .current_dir(&project)
            .output()
            .unwrap()
    });
    assert!(
        run.status.success(),
        "stdout: {}\nstderr: {}",
        String::from_utf8_lossy(&run.stdout),
        String::from_utf8_lossy(&run.stderr)
    );
    let html = String::from_utf8(run.stdout).unwrap();
    assert!(html.contains("<h1 data-key=\"h\">Installed</h1>"), "{html}");
    assert!(html.contains("data-action=\"go\""), "{html}");
}

#[test]
fn rift_ui_wasm_and_dom_reconciler_work_end_to_end_in_node() {
    if !common::bounded("node --version", || {
        Command::new("node").arg("--version").output()
    })
    .is_ok_and(|o| o.status.success())
    {
        return;
    }

    let dir = TestDir::new("rift-ui-wasm");
    let wasm_out = dir.join("ui_demo.wasm");
    let js_out = dir.join("ui_demo.mjs");
    let dom_runtime = Path::new(PACKAGE).join("runtime/dom.mjs");

    let build = common::bounded("rift build --wasm --js rift-ui", || {
        Command::new(env!("CARGO_BIN_EXE_rift"))
            .args([
                "build",
                "--wasm",
                "--js",
                PACKAGE,
                "--entry",
                "demo.wasm_entry",
                "-o",
                wasm_out.to_str().unwrap(),
            ])
            .output()
            .unwrap()
    });
    assert!(
        build.status.success(),
        "wasm build failed: {}",
        String::from_utf8_lossy(&build.stderr)
    );

    let runner = format!(
        r#"
import {{ pathToFileURL }} from "node:url";
const {{ instantiate }} = await import(pathToFileURL({:?}).href);
const {{ mountRiftUi }} = await import(pathToFileURL({:?}).href);

// Lightweight mock DOM verifying real incremental DOM patching without a browser.
class MockNode {{
  constructor(kind, tagOrText) {{
    this.kind = kind;
    this.tag = kind === "el" ? tagOrText : "";
    this.textContent = kind === "text" || kind === "comment" ? tagOrText : "";
    this.attrs = new Map();
    this.childNodes = [];
    this.parentNode = null;
    this.value = "";
    this.checked = false;
    this.disabled = false;
    this.focusCount = 0;
  }}
  focus() {{
    this.focusCount += 1;
    doc.activeElement = this;
  }}
  setAttribute(k, v) {{ this.attrs.set(k, String(v)); }}
  getAttribute(k) {{ return this.attrs.has(k) ? this.attrs.get(k) : null; }}
  removeAttribute(k) {{ this.attrs.delete(k); }}
  appendChild(child) {{
    child.parentNode = this;
    this.childNodes.push(child);
    return child;
  }}
  removeChild(child) {{
    const idx = this.childNodes.indexOf(child);
    if (idx >= 0) {{
      this.childNodes.splice(idx, 1);
      child.parentNode = null;
    }}
    return child;
  }}
  replaceChild(next, old) {{
    const idx = this.childNodes.indexOf(old);
    if (idx >= 0) {{
      old.parentNode = null;
      next.parentNode = this;
      this.childNodes[idx] = next;
    }}
    return old;
  }}
  toText() {{
    if (this.kind === "text") return this.textContent;
    if (this.kind === "comment") return "";
    return this.childNodes.map((c) => c.toText()).join(" ");
  }}
}}

const doc = {{
  activeElement: null,
  createElement: (tag) => new MockNode("el", tag),
  createTextNode: (t) => new MockNode("text", t),
  createComment: (t) => new MockNode("comment", t),
}};

const sdk = await instantiate();
const container = new MockNode("el", "div");
const app = mountRiftUi(sdk, container, {{ document: doc }});

if (!app.getRoot().toText().includes("Rift UI Tasks")) {{
  throw new Error("initial render missing title");
}}
const initialRoot = app.getRoot();

const s1 = app.dispatch("input", "task:draft", "Ship v0.3.0");
if (s1.audit_count !== 0 || s1.state.draft !== "Ship v0.3.0") {{
  throw new Error("input step failed: " + JSON.stringify(s1));
}}
const s2 = app.dispatch("click", "task:add", "");
if (s2.audit_count !== 0 || s2.state.tasks.length !== 3 || s2.state.draft !== "") {{
  throw new Error("add step failed: " + JSON.stringify(s2));
}}
// Activating Add must serialize and execute Focus("task:draft") against the draft input.
if (!doc.activeElement || doc.activeElement.getAttribute("data-input") !== "task:draft") {{
  throw new Error("Add did not return focus to data-input=task:draft");
}}
// Root DOM element must be preserved in-place via incremental patching (no full replace).
if (app.getRoot() !== initialRoot) {{
  throw new Error("root DOM element was unexpectedly replaced instead of patched");
}}
if (!app.getRoot().toText().includes("Ship v0.3.0")) {{
  throw new Error("patched DOM missing newly added task text");
}}
const s3 = app.dispatch("toggle", "toggle:2", "true");
const s3b = app.dispatch("toggle", "toggle:2", "true");
if (s3.audit_count !== 0 || s3b.audit_count !== 0 || !s3b.state.tasks.find((t) => t.id === 2).done) {{
  throw new Error("repeated toggle should preserve checked value");
}}
const s4 = app.dispatch("click", "filter:done", "");
if (s4.audit_count !== 0 || !app.getRoot().toText().includes("Ship constant-memory Wasm UI")) {{
  throw new Error("filter:done failed");
}}
if (!/<button[^>]*data-action="filter:done"[^>]*aria-pressed="true"/.test(s4.html)) {{
  throw new Error("active filter:done button missing aria-pressed=true: " + s4.html);
}}
if (!/<button[^>]*data-action="filter:all"[^>]*aria-pressed="false"/.test(s4.html)) {{
  throw new Error("inactive filter:all button missing aria-pressed=false: " + s4.html);
}}
if (app.getRoot().toText().includes("Ship v0.3.0")) {{
  throw new Error("filter:done leaked active task into DOM");
}}
const s5 = app.dispatch("click", "filter:all", "");
const sOverflow = app.dispatch("click", "delete:9223372036854775808", "");
const s6 = app.dispatch("click", "delete:1", "");
if (s5.audit_count !== 0 || sOverflow.state.tasks.length !== 3 || s6.audit_count !== 0 || s6.state.tasks.length !== 2) {{
  throw new Error("delete step failed");
}}

app.unmount();
if (container.childNodes.length !== 0) {{
  throw new Error("unmount did not remove root node");
}}
console.log("RIFT_UI_DOM_OK");
"#,
        js_out.to_str().unwrap(),
        dom_runtime.to_str().unwrap()
    );

    let run = common::bounded("node rift-ui dom reconciler", || {
        Command::new("node")
            .args(["--input-type=module", "-e", &runner])
            .output()
            .unwrap()
    });
    assert!(
        run.status.success(),
        "node rift-ui failed: {}\nstdout: {}",
        String::from_utf8_lossy(&run.stderr),
        String::from_utf8_lossy(&run.stdout)
    );
    assert_eq!(
        String::from_utf8_lossy(&run.stdout).trim(),
        "RIFT_UI_DOM_OK"
    );
}
