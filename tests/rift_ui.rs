mod common;

use common::TestDir;
use std::io::Write;
use std::path::Path;
use std::process::{Command, Stdio};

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

// Verify DOM host opens <dialog> with showModal() and routes cancel to data-close-action.
const modalEvents = [];
class MockDialog extends MockNode {{
  constructor() {{
    super("el", "dialog");
    this.tagName = "DIALOG";
    this.open = false;
    this.showModalCount = 0;
    this.closeCount = 0;
    this.listeners = new Map();
  }}
  addEventListener(type, fn) {{
    const arr = this.listeners.get(type) || [];
    arr.push(fn);
    this.listeners.set(type, arr);
  }}
  showModal() {{
    this.open = true;
    this.showModalCount += 1;
  }}
  close() {{
    this.open = false;
    this.closeCount += 1;
  }}
  fireCancel() {{
    let prevented = false;
    const ev = {{ preventDefault() {{ prevented = true; }} }};
    for (const fn of this.listeners.get("cancel") || []) fn(ev);
    return prevented;
  }}
}}
const modalDoc = {{
  createElement: (tag) => (tag === "dialog" ? new MockDialog() : new MockNode("el", tag)),
  createTextNode: (t) => new MockNode("text", t),
  createComment: (t) => new MockNode("comment", t),
}};
const modalSdk = {{
  wasm_init: () =>
    JSON.stringify({{
      state: {{ open: true }},
      tree: {{
        t: "el",
        tag: "dialog",
        key: "m",
        attrs: {{ open: "true", "data-role": "modal", "data-close-action": "modal:close", "aria-label": "Confirm" }},
        children: [{{ t: "text", v: "Sure?" }}],
      }},
    }}),
  wasm_step: (_s, kind, target) => {{
    modalEvents.push([kind, target]);
    return JSON.stringify({{
      state: {{ open: false }},
      patches: [{{ op: "replace", node: {{ t: "empty" }} }}],
      cmd: {{ op: "noop" }},
    }});
  }},
}};
const modalContainer = new MockNode("el", "div");
const modalApp = mountRiftUi(modalSdk, modalContainer, {{ document: modalDoc }});
const dlg = modalApp.getRoot();
if (dlg.showModalCount !== 1 || !dlg.open) {{
  throw new Error("DOM host did not call showModal() on <dialog>");
}}
if (!dlg.fireCancel()) {{
  throw new Error("DOM host cancel handler must call preventDefault()");
}}
if (modalEvents.length !== 1 || modalEvents[0][0] !== "click" || modalEvents[0][1] !== "modal:close") {{
  throw new Error("DOM host cancel did not dispatch data-close-action");
}}
if (modalApp.getRoot().kind !== "comment") {{
  throw new Error("modal was not closed via Rift state patch");
}}
if (dlg.closeCount !== 1 || dlg.open) {{
  throw new Error("DOM host did not call close() on open modal before detaching");
}}
modalApp.unmount();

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

#[test]
fn rift_ui_wasm_and_expo_native_runtime_work_end_to_end_in_node() {
    if !common::bounded("node --version", || {
        Command::new("node").arg("--version").output()
    })
    .is_ok_and(|o| o.status.success())
    {
        return;
    }

    let dir = TestDir::new("rift-ui-expo-wasm");
    let wasm_out = dir.join("ui_demo.wasm");
    let js_out = dir.join("ui_demo.mjs");
    let expo_runtime = Path::new(PACKAGE).join("runtime/expo.mjs");

    let build = common::bounded("rift build --wasm --js rift-ui expo", || {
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
const {{
  DEFAULT_DARK_THEME,
  DEFAULT_LIGHT_THEME,
  applyVNodePatches,
  parseBoxStyle,
  resolveTheme,
  createRiftUiStore,
  renderVNodeToNative,
  createRiftExpoComponent,
}} = await import(pathToFileURL({:?}).href);

function assert(cond, msg) {{
  if (!cond) throw new Error("ASSERT FAILED: " + msg);
}}

// Lightweight React + React Native harness for headless Node verification.
let activeUnsub = null;
let notifyCount = 0;
const React = {{
  createElement(type, props, ...children) {{
    return {{ type, props: props || {{}}, children: children.flat() }};
  }},
  useSyncExternalStore(subscribe, getSnapshot) {{
    if (activeUnsub) activeUnsub();
    activeUnsub = subscribe(() => {{
      notifyCount += 1;
    }});
    return getSnapshot();
  }},
}};

const RN = {{
  View: "RN.View",
  Text: "RN.Text",
  Pressable: "RN.Pressable",
  TextInput: "RN.TextInput",
  Switch: "RN.Switch",
  ScrollView: "RN.ScrollView",
  Modal: "RN.Modal",
  SafeAreaView: "RN.SafeAreaView",
}};

function collectElText(el) {{
  if (el === null || el === undefined || typeof el === "boolean") return "";
  if (typeof el === "string" || typeof el === "number") return String(el);
  return (el.children || []).map(collectElText).filter(Boolean).join(" ");
}}

function findAll(el, pred, acc = []) {{
  if (!el || typeof el !== "object") return acc;
  if (pred(el)) acc.push(el);
  for (const ch of el.children || []) findAll(ch, pred, acc);
  return acc;
}}

function findOne(el, pred, label) {{
  const found = findAll(el, pred);
  assert(found.length === 1, `expected 1 match for ${{label}}, got ${{found.length}}`);
  return found[0];
}}

// Commit ref callbacks the way React does across renders.
let committedRefs = [];
function commitTree(el) {{
  for (const old of committedRefs) old(null);
  committedRefs = [];
  const focusHandles = new Map();
  function walk(node) {{
    if (!node || typeof node !== "object") return;
    if (typeof node.props?.ref === "function") {{
      const handle = {{
        testID: node.props.testID,
        focusCount: 0,
        focus() {{
          this.focusCount += 1;
        }},
      }};
      node.props.ref(handle);
      committedRefs.push(node.props.ref);
      if (node.props.testID) focusHandles.set(node.props.testID, handle);
    }}
    for (const ch of node.children || []) walk(ch);
  }}
  walk(el);
  return focusHandles;
}}

// 1. Full compiled Wasm task app running through createRiftExpoComponent
const sdk = await instantiate();
const focusedIds = [];
const expoApp = createRiftExpoComponent(React, RN, sdk, {{
  theme: "light",
  onFocus: (targetId) => focusedIds.push(targetId),
}});

const snap0 = expoApp.store.getSnapshot();
let tree = expoApp.Component();
let handles = commitTree(tree);
assert(collectElText(tree).includes("Rift UI Tasks"), "initial RN render missing title");

// Verify numeric RN styles parsed from box_to_css (no CSS strings leaking).
const styledRows = findAll(
  tree,
  (e) => e.type === RN.View && e.props.style && e.props.style.flexDirection === "row"
);
assert(styledRows.length >= 2, "expected RN row Views with numeric styles");
assert(typeof styledRows[0].props.style.gap === "number", "gap must be numeric in RN style");

// Type into TextInput via onChangeText
const draftInput0 = findOne(tree, (e) => e.type === RN.TextInput, "draft TextInput");
assert(draftInput0.props.value === "", "initial draft value must be empty");
draftInput0.props.onChangeText("Ship Expo");
assert(notifyCount === 1, "useSyncExternalStore listener should fire on dispatch");
const snap1 = expoApp.store.getSnapshot();
assert(snap1.version === 1, "snapshot version should increment");
assert(snap0.tree !== snap1.tree, "snapshots must be immutable new references");

tree = expoApp.Component();
handles = commitTree(tree);
const draftInput1 = findOne(tree, (e) => e.type === RN.TextInput, "draft TextInput after input");
assert(draftInput1.props.value === "Ship Expo", "controlled TextInput value did not update");

// Verify onKeyPress Enter does NOT double-submit (onSubmitEditing owns Enter).
draftInput1.props.onKeyPress({{ nativeEvent: {{ key: "Enter" }} }});
assert(expoApp.getState().tasks.length === 2, "onKeyPress Enter must not submit");

// Submit via onSubmitEditing -> adds task + runs Command.Focus("task:draft")
const draftHandle = handles.get("draft");
assert(draftHandle && draftHandle.focusCount === 0, "expected mounted draft TextInput handle");
draftInput1.props.onSubmitEditing();
assert(expoApp.getState().tasks.length === 3, "onSubmitEditing should add task");
assert(expoApp.getState().draft === "", "onSubmitEditing should clear draft");
assert(draftHandle.focusCount === 1, "Command.Focus should invoke .focus() on TextInput ref");
assert(focusedIds.includes("task:draft"), "onFocus callback should receive task:draft");

tree = expoApp.Component();
handles = commitTree(tree);
assert(collectElText(tree).includes("Ship Expo"), "RN tree missing newly added task");

// Toggle Switch for task 2
const switch2 = findOne(
  tree,
  (e) => e.type === RN.Switch && e.props.testID === "chk-2",
  "task 2 Switch"
);
assert(switch2.props.value === false, "task 2 switch should start unchecked");
switch2.props.onValueChange(true);
tree = expoApp.Component();
const switch2After = findOne(
  tree,
  (e) => e.type === RN.Switch && e.props.testID === "chk-2",
  "task 2 Switch after toggle"
);
assert(switch2After.props.value === true, "task 2 switch should be checked");

// Press filter:done Pressable -> verify aria-pressed -> accessibilityState.selected
const doneBtn = findOne(
  tree,
  (e) => e.type === RN.Pressable && e.props.testID === "filter:done",
  "filter:done Pressable"
);
doneBtn.props.onPress();
tree = expoApp.Component();
const doneBtnActive = findOne(
  tree,
  (e) => e.type === RN.Pressable && e.props.testID === "filter:done",
  "active filter:done Pressable"
);
assert(doneBtnActive.props.accessibilityState?.selected === true, "active filter should set selected=true");
assert(!collectElText(tree).includes("Ship Expo"), "filter:done leaked active task");

// Switch back to all and delete task 1
findOne(tree, (e) => e.type === RN.Pressable && e.props.testID === "filter:all", "filter:all").props.onPress();
tree = expoApp.Component();
findOne(tree, (e) => e.type === RN.Pressable && e.props.testID === "del-1", "del-1").props.onPress();
assert(expoApp.getState().tasks.length === 2, "delete Pressable should remove task 1");

// 2. Stale-unmount safety on makeRefCallback, wire Command.Navigate (`url`), atomic rollback, & deep freeze
const refA = expoApp.store.makeRefCallback(["slot:x"]);
const refB = expoApp.store.makeRefCallback(["slot:x"]);
let focusedB = 0;
const instA = {{ focus() {{ throw new Error("stale ref A focused"); }} }};
const instB = {{ focus() {{ focusedB += 1; }} }};
refA(instA);
refB(instB);
refA(null); // stale unmount must NOT delete instB
const navEvents = [];
const emitEvents = [];
let seenStates = [];
const mockSdk = {{
  wasm_init: () =>
    JSON.stringify({{
      state: {{ n: 0 }},
      tree: {{ t: "el", tag: "div", key: "root", attrs: {{ "data-v": "0" }}, children: [] }},
    }}),
  wasm_step: (prevJson, kind, target, payload) => {{
    seenStates.push(JSON.parse(prevJson).n);
    if (kind === "bad_patch") {{
      return JSON.stringify({{
        state: {{ n: 999 }},
        patches: [{{ op: "bogus_op" }}],
        cmd: {{ op: "noop" }},
      }});
    }}
    return JSON.stringify({{
      state: {{ n: 1 }},
      patches: [{{ op: "set_attr", name: "data-v", value: "1" }}],
      cmd: {{
        op: "batch",
        commands: [
          {{ op: "focus", target: "slot:x" }},
          {{ op: "navigate", url: "/tasks/42" }},
          {{ op: "emit", name: kind, payload: `${{target}}:${{payload}}` }},
        ],
      }},
    }});
  }},
}};
const mockStore = createRiftUiStore(mockSdk, {{
  onNavigate: (r) => navEvents.push(r),
  onEmit: (n, p) => emitEvents.push([n, p]),
}});
// Verify deep immutability of exposed tree snapshots.
assert(Object.isFrozen(mockStore.getTree().attrs), "getTree().attrs must be frozen");
let threwMutate = false;
try {{
  mockStore.getTree().attrs["data-v"] = "hacked";
}} catch (_e) {{
  threwMutate = true;
}}
assert(threwMutate, "mutating exposed snapshot tree attrs must throw");

// Verify throwing patch rolls back / does not advance stateJson.
let threwBadPatch = false;
try {{
  mockStore.dispatch("bad_patch", "x", "");
}} catch (_e) {{
  threwBadPatch = true;
}}
assert(threwBadPatch, "unknown patch op must throw");
assert(mockStore.getState().n === 0, "failed patch must not commit state");

const mRefA = mockStore.makeRefCallback(["slot:x"]);
const mRefB = mockStore.makeRefCallback(["slot:x"]);
mRefA(instA);
mRefB(instB);
mRefA(null);
mockStore.dispatch("click", "go", "ok");
assert(seenStates[1] === 0, "stateJson must not advance across a failed patch");
assert(focusedB === 1, "stale ref unmount clobbered active ref");
assert(navEvents[0] === "/tasks/42", "Command.Navigate (url) failed");
assert(emitEvents[0][0] === "click" && emitEvents[0][1] === "go:ok", "Command.Emit failed");

// Deferred focus when a newly mounted ref attaches after dispatch
mRefB(null);
mockStore.dispatch("click", "go", "late");
let lateFocused = 0;
const mRefLate = mockStore.makeRefCallback(["slot:x"]);
mRefLate({{ focus() {{ lateFocused += 1; }} }});
assert(lateFocused === 1, "deferred Command.Focus should fire once newly mounted ref attaches");

// Abandoned deferred focus expires on next committed dispatch
const noopSdk = {{
  wasm_init: () => JSON.stringify({{ state: {{ step: 0 }}, tree: {{ t: "empty" }} }}),
  wasm_step: (_s, kind) =>
    JSON.stringify({{
      state: {{ step: kind === "ask" ? 1 : 2 }},
      patches: [],
      cmd: kind === "ask" ? {{ op: "focus", target: "ephemeral" }} : {{ op: "noop" }},
    }}),
}};
const expStore = createRiftUiStore(noopSdk);
expStore.dispatch("ask", "x", "");
expStore.dispatch("next", "x", "");
let expiredFocused = 0;
expStore.makeRefCallback(["ephemeral"])({{ focus() {{ expiredFocused += 1; }} }});
assert(expiredFocused === 0, "abandoned deferred focus must expire on subsequent dispatch");

// 3. Mobile primitives: safe_area, scroll_view, modal (open/closed/fallback), progress, tab, dark theme
const mobileDispatches = [];
const mobileCtx = {{
  theme: resolveTheme("dark"),
  dispatch: (k, t, p) => mobileDispatches.push([k, t, p]),
  registerRef: () => {{}},
}};

const mobileVNode = {{
  t: "elem",
  tag: "main",
  key: "screen",
  attrs: {{ "data-role": "safe-area", style: "display:flex;flex-direction:column;padding:12px" }},
  children: [
    {{
      t: "elem",
      tag: "div",
      key: "scroller",
      attrs: {{ "data-role": "scroll", style: "display:flex;flex-direction:column;gap:8px;flex:2;overflow-y:auto" }},
      children: [
        {{
          t: "elem",
          tag: "div",
          key: "prog",
          attrs: {{ "data-role": "progress", "data-tone": "success", "data-value": "1", "data-max": "3", "aria-label": "Upload" }},
          children: [],
        }},
        {{
          t: "elem",
          tag: "button",
          key: "tab-active",
          attrs: {{ "data-role": "tab", role: "tab", "data-action": "tab:1", "aria-selected": "true", "data-tone": "primary" }},
          children: [{{ t: "text", v: "Overview" }}],
        }},
        {{
          t: "elem",
          tag: "button",
          key: "btn-disabled",
          attrs: {{ "data-action": "nope", disabled: "true" }},
          children: [{{ t: "text", v: "Locked" }}],
        }},
        {{
          t: "elem",
          tag: "input",
          key: "pw",
          attrs: {{ type: "password", "data-input": "auth:pw", value: "s3cr3t", "aria-label": "Password" }},
          children: [],
        }},
      ],
    }},
    {{
      t: "elem",
      tag: "dialog",
      key: "confirm-modal",
      attrs: {{ open: "true", "data-role": "modal", "data-close-action": "modal:close", "aria-label": "Confirm" }},
      children: [{{ t: "text", v: "Proceed?" }}],
    }},
    {{
      t: "elem",
      tag: "dialog",
      key: "closed-modal",
      attrs: {{ open: "false", "data-role": "modal", "data-close-action": "modal:close", "aria-label": "Hidden" }},
      children: [{{ t: "text", v: "Secret" }}],
    }},
    {{
      t: "elem",
      tag: "dialog",
      key: "bare-modal",
      attrs: {{ "data-role": "modal", "data-close-action": "modal:close", "aria-label": "Bare" }},
      children: [{{ t: "text", v: "Unopened" }}],
    }},
  ],
}};

const renderedMobile = renderVNodeToNative(React, RN, mobileVNode, mobileCtx);
assert(renderedMobile.type === RN.SafeAreaView, "safe_area should render SafeAreaView");
assert(renderedMobile.props.style.backgroundColor === DEFAULT_DARK_THEME.background, "dark theme background mismatch");

const scrollEl = findOne(renderedMobile, (e) => e.type === RN.ScrollView, "ScrollView");
assert(scrollEl.props.style.flex === 2, "ScrollView flex should stay on outer style");
assert(scrollEl.props.contentContainerStyle.gap === 8, "ScrollView gap should live on contentContainerStyle");
assert(!("overflow-y" in scrollEl.props.contentContainerStyle), "web overflow-y should be dropped");

const progEl = findOne(renderedMobile, (e) => e.props?.accessibilityRole === "progressbar", "progress");
assert(progEl.props.accessibilityValue.now === 1 && progEl.props.accessibilityValue.max === 3, "progress a11y value mismatch");
assert(collectElText(progEl) === "33%", "progress pct should match Rift integer truncation (33%)");

// Verify exact BigInt progress percentage near I64::MAX (no IEEE-754 rounding to 100%).
const hugeProgEl = renderVNodeToNative(
  React,
  RN,
  {{
    t: "elem",
    tag: "div",
    key: "huge-prog",
    attrs: {{
      "data-role": "progress",
      "data-tone": "primary",
      "data-value": "9223372036854775806",
      "data-max": "9223372036854775807",
      "aria-label": "Huge",
    }},
    children: [],
  }},
  mobileCtx
);
assert(collectElText(hugeProgEl) === "99%", "huge I64 progress must stay 99% without float rounding");

const tabEl = findOne(renderedMobile, (e) => e.props?.accessibilityRole === "tab", "tab");
assert(tabEl.props.accessibilityState.selected === true, "tab selected state mismatch");

const disabledBtn = findOne(renderedMobile, (e) => e.props?.testID === "btn-disabled", "disabled btn");
disabledBtn.props.onPress();
assert(mobileDispatches.length === 0, "disabled Pressable must not dispatch");

const pwInput = findOne(renderedMobile, (e) => e.type === RN.TextInput && e.props?.testID === "pw", "password TextInput");
assert(pwInput.props.secureTextEntry === true, "password input must enable secureTextEntry");

const modalEl = findOne(renderedMobile, (e) => e.type === RN.Modal, "open Modal");
assert(modalEl.props.visible === true, "Modal should be visible");
assert(!collectElText(renderedMobile).includes("Secret"), "closed modal must render null");
assert(!collectElText(renderedMobile).includes("Unopened"), "bare dialog without open attr must render null");
modalEl.props.onRequestClose();
assert(
  mobileDispatches.length === 1 &&
    mobileDispatches[0][0] === "click" &&
    mobileDispatches[0][1] === "modal:close",
  "Modal onRequestClose should dispatch click on data-close-action"
);

// 4. parseBoxStyle & prototype-pollution guard in applyVNodePatches
const parsed = parseBoxStyle("display:flex;border:none;border-radius:10px;width:100%;padding:8px", DEFAULT_LIGHT_THEME);
assert(!("display" in parsed) && !("borderWidth" in parsed), "display and border:none must be skipped");
assert(parsed.borderRadius === 10 && parsed.width === "100%" && parsed.padding === 8, "parseBoxStyle mismatch");

// Also verify applyVNodePatches accepts wire-serialized `t: "el"` nodes from ssr.node_to_json.
const wireNode = {{ t: "el", tag: "div", key: "k", attrs: {{ a: "1" }}, children: [] }};
const patched = applyVNodePatches(wireNode, [
  {{ op: "set_attr", name: "__proto__", value: "polluted" }},
  {{ op: "set_attr", name: "constructor", value: "polluted" }},
  {{ op: "set_attr", name: "b", value: "2" }},
]);
assert(patched.attrs.b === "2" && !Object.prototype.hasOwnProperty.call(patched.attrs, "__proto__"), "prototype pollution guard failed");
assert(!("b" in wireNode.attrs), "applyVNodePatches mutated input node");
assert(Object.isFrozen(patched) && Object.isFrozen(patched.attrs), "patched node must be frozen");

// Verify disabled Switch & TextInput suppress dispatches, and generic <dialog open> renders inline View.
const disabledDispatches = [];
const disabledCtx = {{
  theme: DEFAULT_LIGHT_THEME,
  dispatch: (k, t, p) => disabledDispatches.push([k, t, p]),
  registerRef: () => {{}},
}};
const disabledSw = renderVNodeToNative(
  React,
  RN,
  {{ t: "elem", tag: "input", key: "dsw", attrs: {{ type: "checkbox", "data-toggle": "t:1", disabled: "true" }}, children: [] }},
  disabledCtx
);
assert(disabledSw.props.disabled === true, "disabled Switch must set disabled=true");
disabledSw.props.onValueChange(true);
const disabledTxt = renderVNodeToNative(
  React,
  RN,
  {{ t: "elem", tag: "input", key: "dtxt", attrs: {{ type: "text", "data-input": "i:1", disabled: "true" }}, children: [] }},
  disabledCtx
);
assert(disabledTxt.props.editable === false, "disabled TextInput must set editable=false");
disabledTxt.props.onChangeText("blocked");
disabledTxt.props.onSubmitEditing();
assert(disabledDispatches.length === 0, "disabled Switch/TextInput must not dispatch");

const inlineDlg = renderVNodeToNative(
  React,
  RN,
  {{ t: "elem", tag: "dialog", key: "nonmodal", attrs: {{ open: "true" }}, children: [{{ t: "text", v: "Inline" }}] }},
  disabledCtx
);
assert(inlineDlg.type === RN.View, "generic <dialog open> without data-role=modal must render inline View");

if (activeUnsub) activeUnsub();
console.log("RIFT_UI_EXPO_OK");
"#,
        js_out.to_str().unwrap(),
        expo_runtime.to_str().unwrap()
    );

    let run = common::bounded("node rift-ui expo runtime", || {
        Command::new("node")
            .args(["--input-type=module", "-e", &runner])
            .output()
            .unwrap()
    });
    assert!(
        run.status.success(),
        "node rift-ui expo failed: {}\nstdout: {}",
        String::from_utf8_lossy(&run.stderr),
        String::from_utf8_lossy(&run.stdout)
    );
    assert_eq!(
        String::from_utf8_lossy(&run.stdout).trim(),
        "RIFT_UI_EXPO_OK"
    );
}

#[test]
fn rift_ui_m2_mcp_server_and_visual_diff_png() {
    let dir = TestDir::new("rift-ui-mcp");
    let diff_png = dir.join("ui_visual_diff.png");

    let rpc = format!(
        "{{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"initialize\",\"params\":{{}}}}\n\
{{\"jsonrpc\":\"2.0\",\"method\":\"notifications/initialized\"}}\n\
{{\"jsonrpc\":\"2.0\",\"id\":2,\"method\":\"tools/list\"}}\n\
{{\"jsonrpc\":\"2.0\",\"id\":3,\"method\":\"tools/call\",\"params\":{{\"name\":\"ui_inspect\",\"arguments\":{{}}}}}}\n\
{{\"jsonrpc\":\"2.0\",\"id\":4,\"method\":\"tools/call\",\"params\":{{\"name\":\"ui_click\",\"arguments\":{{\"action_id\":\"delete:2\"}}}}}}\n\
{{\"jsonrpc\":\"2.0\",\"id\":5,\"method\":\"tools/call\",\"params\":{{\"name\":\"ui_diff\",\"arguments\":{{\"path\":{:?}}}}}}}\n",
        diff_png.to_str().unwrap()
    );

    let output = common::bounded("rift-ui mcp", || {
        let mut child = Command::new(env!("CARGO_BIN_EXE_rift"))
            .args(["run", PACKAGE, "--entry", "mcp.run_demo_mcp"])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        child
            .stdin
            .as_mut()
            .unwrap()
            .write_all(rpc.as_bytes())
            .unwrap();
        child.wait_with_output().unwrap()
    });
    assert!(
        output.status.success(),
        "rift-ui mcp failed: stdout={}\nstderr={}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    let out = String::from_utf8(output.stdout).unwrap();
    let lines: Vec<&str> = out.lines().collect();
    assert_eq!(lines.len(), 5, "expected 5 JSON-RPC replies:\n{out}");
    assert!(lines[0].contains("\"protocolVersion\":\"2024-11-05\""));
    assert!(lines[1].contains("\"ui_diff\"") && lines[1].contains("\"ui_explore\""));
    assert!(lines[2].contains("\"isError\":false"));
    assert!(lines[3].contains("\"isError\":false"));
    assert!(
        lines[4].contains("\"isError\":false")
            && lines[4].contains("changed_pixels")
            && !lines[4].contains("\\\"changed_pixels\\\":0"),
        "expected non-zero pixel diff after delete:2 click: {}",
        lines[4]
    );

    let png = std::fs::read(&diff_png).expect("ui_visual_diff.png should exist");
    assert!(
        png.len() > 200_000,
        "unexpectedly small diff PNG: {}",
        png.len()
    );
    assert_eq!(&png[..8], &[137, 80, 78, 71, 13, 10, 26, 10]);
}

/// Runs a check of `runtime/` in Node.js, when it is installed.
fn check_in_node(script: &str, says: &str) {
    if !Command::new("node")
        .arg("--version")
        .output()
        .is_ok_and(|o| o.status.success())
    {
        return;
    }
    let out = common::bounded(script, || {
        Command::new("node")
            .arg(Path::new(PACKAGE).join("runtime").join(script))
            .output()
            .unwrap()
    });
    assert!(
        out.status.success() && String::from_utf8_lossy(&out.stdout).contains(says),
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
}

#[test]
fn the_javascript_hosts_run_the_jobs_of_an_app() {
    check_in_node("check_jobs.mjs", "jobs-ok");
}

#[test]
fn a_page_follows_the_end_of_a_feed_and_opens_only_safe_links() {
    check_in_node("check_dom.mjs", "dom-ok");
}

/// A function whose frame is too large for machine code sends the whole program to the
/// typed interpreter, about seven times slower, and nothing says so.
#[test]
#[cfg(all(
    any(target_arch = "aarch64", target_arch = "x86_64"),
    any(target_os = "macos", target_os = "linux")
))]
fn a_session_with_every_part_of_an_app_runs_as_machine_code() {
    let mut files = Vec::new();
    for package in ["rift-ui", "rift-chat"] {
        let folder = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("packages")
            .join(package);
        for entry in std::fs::read_dir(folder).unwrap() {
            let path = entry.unwrap().path();
            if path.extension().is_some_and(|e| e == "rift") {
                files.push(path);
            }
        }
    }
    // The parts of the app that open a window need the packages for windows.
    let needs_window = ["chats.rift", "bench_chat.rift", "check_phone.rift"];
    files.retain(|p| !needs_window.iter().any(|n| p.ends_with(n)));
    for name in ["web_client.rift", "web_sse.rift"] {
        files.push(
            Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("packages/rift-web")
                .join(name),
        );
    }
    files.sort();
    let texts: Vec<(String, String)> = files
        .iter()
        .map(|p| {
            (
                p.to_string_lossy().into_owned(),
                std::fs::read_to_string(p).unwrap(),
            )
        })
        .collect();
    let texts: Vec<(&str, &str)> = texts
        .iter()
        .map(|(n, t)| (n.as_str(), t.as_str()))
        .collect();
    let ws = common::modes::workspace(&texts);
    let entry = ws.lookup("chat_session", "sends_a_message").unwrap();
    let native = rift::vm::Native::Typed;
    let (outcome, stats) = common::modes::run_entry(&ws, entry, Vec::new(), native, None);
    let result = outcome.result.expect("the session ends well");
    assert!(result.contains("true"), "{result}");
    assert!(stats.machine_entries + stats.owned_machine_entries > 0);
}
