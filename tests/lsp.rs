//! Editor sessions over memory streams and the CLI.

mod common;

use common::TestDir;
use rift::json::{Json, parse};
use std::io::{BufRead, Cursor, Read, Write};
use std::path::Path;
use std::process::{Command, Stdio};

fn quoted(s: &str) -> String {
    Json::Str(s.into()).to_string()
}

#[derive(Default)]
struct Client(Vec<u8>);

impl Client {
    fn frame(&mut self, body: &str) {
        write!(self.0, "Content-Type: application/vscode-jsonrpc; charset=utf-8\r\ncOnTeNt-LeNgTh: {}\r\n\r\n{body}", body.len()).unwrap();
    }
    fn call(&mut self, id: i32, method: &str, params: &str) {
        self.frame(&format!(
            r#"{{"jsonrpc":"2.0","id":{id},"method":"{method}","params":{params}}}"#
        ));
    }
    fn notify(&mut self, method: &str, params: &str) {
        self.frame(&format!(
            r#"{{"jsonrpc":"2.0","method":"{method}","params":{params}}}"#
        ));
    }
    fn start() -> Self {
        let mut client = Self::default();
        client.call(1, "initialize", "{}");
        client.notify("initialized", "{}");
        client
    }
    fn finish(&mut self) {
        self.call(99, "shutdown", "null");
        self.notify("exit", "null");
    }
    fn run(&self, root: &Path, files: &[(&str, &str)]) -> Vec<Json> {
        let mut out = Vec::new();
        let sources = files
            .iter()
            .map(|(path, text)| (path.to_string(), text.to_string()))
            .collect();
        assert!(rift::lsp::serve_io(root, sources, self.0.as_slice(), &mut out).unwrap());
        messages(out)
    }
    fn open(&mut self, uri: &str, text: &str) {
        self.notify(
            "textDocument/didOpen",
            &format!(
                r#"{{"textDocument":{{"uri":"{uri}","languageId":"rift","version":1,"text":{}}}}}"#,
                quoted(text)
            ),
        );
    }
    fn change(&mut self, uri: &str, version: i32, text: &str) {
        self.notify("textDocument/didChange",&format!(r#"{{"textDocument":{{"uri":"{uri}","version":{version}}},"contentChanges":[{{"text":{}}}]}}"#,quoted(text)));
    }
}
fn messages(bytes: Vec<u8>) -> Vec<Json> {
    let mut reader = Cursor::new(bytes);
    let mut out = Vec::new();
    let mut line = String::new();
    while reader.read_line(&mut line).unwrap() != 0 {
        let len = line
            .trim()
            .strip_prefix("Content-Length: ")
            .unwrap()
            .parse()
            .unwrap();
        line.clear();
        reader.read_line(&mut line).unwrap();
        assert_eq!(line, "\r\n");
        line.clear();
        let mut body = vec![0; len];
        reader.read_exact(&mut body).unwrap();
        out.push(parse(std::str::from_utf8(&body).unwrap()).unwrap());
    }
    out
}
fn response(all: &[Json], id: i32) -> &Json {
    all.iter()
        .find(|m| m.get("id") == Some(&Json::Num(id.to_string())))
        .unwrap()
}
fn result(all: &[Json], id: i32) -> &Json {
    response(all, id).get("result").unwrap()
}
fn array(j: &Json) -> &[Json] {
    let Json::Array(items) = j else { panic!("{j}") };
    items
}
fn uri(root: &Path, name: &str) -> String {
    let path = root
        .to_str()
        .unwrap()
        .replace(std::path::MAIN_SEPARATOR, "/")
        .replace(' ', "%20");
    format!(
        "file://{}{path}/{name}",
        if path.starts_with('/') { "" } else { "/" }
    )
}
fn document(uri: &str) -> String {
    format!(r#"{{"textDocument":{{"uri":"{uri}"}}}}"#)
}
fn at(uri: &str, line: usize, col: usize) -> String {
    format!(
        r#"{{"textDocument":{{"uri":"{uri}"}},"position":{{"line":{line},"character":{col}}}}}"#
    )
}
fn diagnostics<'a>(all: &'a [Json], uri: &str) -> Vec<&'a Json> {
    all.iter()
        .filter(|m| m.get("method") == Some(&Json::Str("textDocument/publishDiagnostics".into())))
        .map(|m| m.get("params").unwrap())
        .filter(|p| p.get("uri") == Some(&Json::Str(uri.into())))
        .collect()
}

#[test]
fn cli_resolves_disk_definitions_and_unsaved_calls() {
    let lib = "module lib\n\n/// Return the input.\nfunction same(x: Text) -> Text\nrequires true\n{\n  return x\n}\n";
    let dir = TestDir::with_files("lsp-cli", &[("lib file.rift", lib)]);
    let app = uri(&dir, "app.rift");
    let line = r#"  return "🦀" + lib.same(x)"#;
    let source =
        format!("module app\nimport lib\n\nfunction use_it(x: Text) -> Text {{\n{line}\n}}\n");
    let col = line.split_once("same").unwrap().0.encode_utf16().count();
    let mut client = Client::start();
    client.open(&app, &source);
    client.call(2, "textDocument/definition", &at(&app, 4, col));
    client.call(3, "textDocument/hover", &at(&app, 4, col));
    client.call(4, "textDocument/hover", &at(&app, 4, col + 5));
    client.call(5, "textDocument/documentSymbol", &document(&app));
    client.finish();
    let mut child = Command::new(env!("CARGO_BIN_EXE_rift"))
        .arg("lsp")
        .arg(&*dir)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let output = common::bounded("the LSP session to finish", || {
        child.stdin.take().unwrap().write_all(&client.0).unwrap();
        child.wait_with_output().unwrap()
    });
    assert!(output.status.success());
    let all = messages(output.stdout);
    assert_eq!(
        result(&all, 2).get("uri"),
        Some(&Json::Str(uri(&dir, "lib%20file.rift"))),
        "{all:?}"
    );
    assert_eq!(
        result(&all, 2).get("range"),
        Some(
            &parse(r#"{"start":{"line":3,"character":9},"end":{"line":3,"character":13}}"#)
                .unwrap()
        )
    );
    assert!(
        result(&all, 3)
            .to_string()
            .contains("/// Return the input.")
    );
    assert!(result(&all, 3).to_string().contains("requires true"));
    assert_eq!(
        result(&all, 4).get("contents").unwrap().get("value"),
        Some(&Json::Str("Text".into()))
    );
    assert_eq!(
        array(result(&all, 5))[0].get("name"),
        Some(&Json::Str("use_it".into()))
    );
    assert!(!dir.join("app.rift").exists());
}

#[test]
fn diagnostics_and_edits_use_utf16_on_crlf_lines() {
    let dir = TestDir::new("lsp-repairs");
    let app = uri(&dir, "new.rift");
    let line = r#"  return "🪐" + nane"#;
    let source = format!("module app\r\n\r\nfunction read(name:Text)->Text {{\r\n{line}\r\n}}\r\n");
    let mut c = Client::start();
    c.open(&app, &source);
    let col = line.split_once("nane").unwrap().0.encode_utf16().count();
    let pos = format!(r#"{{"line":3,"character":{col}}}"#);
    let range = format!(r#"{{"start":{pos},"end":{pos}}}"#);
    c.call(
        2,
        "textDocument/codeAction",
        &format!(
            r#"{{"textDocument":{{"uri":"{app}"}},"range":{range},"context":{{"diagnostics":[]}}}}"#
        ),
    );
    c.call(3, "textDocument/formatting", &document(&app));
    c.change(&app, 2, &source.replace("nane", "name"));
    c.change(&app, 1, &source);
    c.notify("textDocument/didClose", &document(&app));
    c.finish();
    let all = c.run(&dir, &[]);
    let published = diagnostics(&all, &app);
    assert_eq!(published.len(), 3);
    let diag = array(published[0].get("diagnostics").unwrap())
        .iter()
        .find(|d| d.get("range").unwrap().get("start") == Some(&parse(&pos).unwrap()))
        .unwrap();
    assert_eq!(diag.get("severity"), Some(&Json::Num("1".into())));
    assert!(diag.get("code").is_some() && diag.get("message").is_some());
    let action = &array(result(&all, 2))[0];
    let edit = &array(
        action
            .get("edit")
            .unwrap()
            .get("changes")
            .unwrap()
            .get(&app)
            .unwrap(),
    )[0];
    assert_eq!(edit.get("range"), diag.get("range"));
    assert_eq!(edit.get("newText"), Some(&Json::Str("name".into())));
    assert_eq!(
        array(result(&all, 3))[0].get("newText"),
        Some(&Json::Str(rift::format::format_file(&source)))
    );
    assert_eq!(published[1].get("version"), Some(&Json::Num("2".into())));
    for clear in &published[1..] {
        assert!(
            array(clear.get("diagnostics").unwrap()).is_empty(),
            "{clear}"
        );
    }
}

#[test]
fn signature_changes_and_close_recheck_dependents() {
    let lib = "module lib\n\nfunction value() -> I64 { return 1 }\n";
    let app = "module app\nimport lib\n\nfunction read() -> I64 { return lib.value() }\n";
    let files = [("lib.rift", lib), ("app.rift", app)];
    let dir = TestDir::with_files("lsp-deps", &files);
    let app_uri = uri(&dir, "app.rift");
    let lib_uri = uri(&dir, "lib.rift");
    let mut c = Client::start();
    c.open(&app_uri, app);
    c.open(&lib_uri, lib);
    c.change(
        &lib_uri,
        2,
        &lib.replace("I64", "Bool").replace("1", "true"),
    );
    c.notify("textDocument/didSave", &document(&lib_uri));
    c.notify("textDocument/didClose", &document(&lib_uri));
    c.finish();
    let all = c.run(&dir, &files);
    let updates = diagnostics(&all, &app_uri);
    assert_eq!(updates.len(), 3);
    assert!(array(updates[0].get("diagnostics").unwrap()).is_empty());
    assert!(!array(updates[1].get("diagnostics").unwrap()).is_empty());
    assert!(array(updates[2].get("diagnostics").unwrap()).is_empty());
    assert_eq!(std::fs::read_to_string(dir.join("lib.rift")).unwrap(), lib);
}

#[test]
fn save_and_preamble_edits_keep_other_open_buffers() {
    let dir = TestDir::new("lsp-buffers");
    let a = uri(&dir, "a.rift");
    let b = uri(&dir, "b.rift");
    let first = "module a\nfunction one() -> I64 { return 1 }\n";
    let extra = "function two() -> I64 { return 2 }\n";
    let mut c = Client::start();
    c.open(&a, first);
    c.open(
        &b,
        "module b\nimport a\nfunction read() -> I64 { return a.two() }\n",
    );
    c.change(&a, 2, &format!("{first}{extra}"));
    c.change(&a, 3, &format!("module renamed\n{extra}"));
    c.notify(
        "textDocument/didSave",
        &format!(
            r#"{{"textDocument":{{"uri":"{a}"}},"text":{}}}"#,
            quoted(&format!("module a\n{extra}"))
        ),
    );
    c.call(2, "textDocument/documentSymbol", &document(&a));
    c.change(&a, 4, "module a\n");
    c.finish();
    let all = c.run(&dir, &[]);
    let updates = diagnostics(&all, &b);
    let has_errors: Vec<_> = updates
        .iter()
        .map(|p| !array(p.get("diagnostics").unwrap()).is_empty())
        .collect();
    assert_eq!(has_errors, [true, false, true, false, true]);
    let symbols = array(result(&all, 2));
    assert_eq!(symbols.len(), 1);
    assert_eq!(symbols[0].get("name"), Some(&Json::Str("two".into())));
    assert!(!dir.join("a.rift").exists());
}

#[test]
fn protocol_errors_preserve_frame_boundaries_and_request_ids() {
    let dir = TestDir::new("lsp-rpc");
    let mut c = Client::default();
    c.frame("{");
    c.call(1, "unknown", "{}");
    c.call(2, "initialize", "{}");
    c.frame(r#"{"jsonrpc":"2.0","id":"abc","method":"unknown"}"#);
    c.notify("unknown", "{}");
    c.call(3, "shutdown", "null");
    c.call(4, "textDocument/hover", "{}");
    let all = c.run(&dir, &[]);
    assert_eq!(all.len(), 6);
    for (i, code) in [(0, -32700), (1, -32002), (3, -32601), (5, -32600)] {
        assert_eq!(
            all[i].get("error").unwrap().get("code"),
            Some(&Json::Num(code.to_string()))
        );
    }
    assert_eq!(all[3].get("id"), Some(&Json::Str("abc".into())));
    assert_eq!(result(&all, 3), &Json::Null);
    let caps = result(&all, 2).get("capabilities").unwrap();
    assert_eq!(
        caps.get("textDocumentSync").unwrap().get("change"),
        Some(&Json::Num("1".into()))
    );
    let mut c = Client::start();
    c.notify("exit", "null");
    assert!(!rift::lsp::serve_io(&dir, Vec::new(), c.0.as_slice(), Vec::new()).unwrap());
}
