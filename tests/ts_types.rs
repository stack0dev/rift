//! Checks TypeScript declarations through the command-line interface.

mod common;

use std::fs;
use std::path::Path;
use std::process::{Command, Output};

use common::TestDir;

fn command() -> Command {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_rift"));
    cmd.arg("ts-types");
    cmd
}

fn stdout(output: Output) -> String {
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout).unwrap()
}

fn check_typescript(path: &Path) {
    let result = Command::new("tsc")
        .args(["--strict", "--noEmit", "--target", "es2020"])
        .arg(path)
        .output();
    match result {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => (),
        result => {
            let output = result.unwrap();
            assert!(
                output.status.success(),
                "{}{}",
                String::from_utf8_lossy(&output.stdout),
                String::from_utf8_lossy(&output.stderr)
            );
        }
    }
}

const SCHEMA: &str = "module schema
type UserId = nominal U64
type Page<T> = record { items: List<T>, cursor: Option<UserId> }
type Event<T> = union { Empty, Item(T), Pair(T, I64) }
type Data = record {
  page: Page<Event<Text>>,
  blobs: Map<Text, List<Option<Result<Bytes, Text>>>>,
  numbers: Map<I32, Option<U64>>,
  count: U32, byte: U8, ratio: F64, flag: Bool, nothing: Unit
}
";

#[test]
fn data_declarations_match_each_wire_format() {
    let dir = TestDir::with_files("ts-types-wire", &[("schema.rift", SCHEMA)]);
    for json in [false, true] {
        let mut cmd = command();
        cmd.arg(&dir);
        if json {
            cmd.arg("--json");
        }
        let text = stdout(cmd.output().unwrap());
        let wide = if json { "number" } else { "bigint" };
        let bytes = if json { "string" } else { "Uint8Array" };
        let map = if json { "Record" } else { "Map" };
        let pairs = if json {
            "Array<[number, number | null]>"
        } else {
            "Map<number, bigint | null>"
        };
        let expected = format!(
            "export type RiftResult<T, E> = {{ ok: true; value: T }} | {{ ok: false; error: E }};

export interface Data {{
  page: Page<Event<string>>;
  blobs: {map}<string, Array<RiftResult<{bytes}, string> | null>>;
  numbers: {pairs};
  count: number;
  byte: number;
  ratio: number;
  flag: boolean;
  nothing: void;
}}

export type Event<T> =
  | {{ tag: \"Empty\" }}
  | {{ tag: \"Item\"; value: T }}
  | {{ tag: \"Pair\"; values: [T, {wide}] }};

export interface Page<T> {{
  items: Array<T>;
  cursor: UserId | null;
}}

export type UserId = {wide};
"
        );
        assert_eq!(text, expected);
    }
}

#[test]
fn web_package_exports_valid_declarations() {
    let dir = TestDir::new("ts-types-web");
    for json in [false, true] {
        let mut cmd = command();
        if json {
            cmd.arg("--json");
        }
        let text = stdout(cmd.arg("packages/rift-web").output().unwrap());
        for name in [
            "Row",
            "DbError",
            "AuthSession",
            "TenantScope",
            "Request",
            "Response",
        ] {
            assert!(text.contains(&format!("export interface {name} {{")));
        }
        for name in ["SqlValue", "Node"] {
            assert!(text.contains(&format!("export type {name} =")));
        }
        assert!(text.contains("{ tag: \"Elem\"; values: [string, Array<Attr>, Array<Node>] }"));
        assert!(text.contains(if json {
            "expires_at_ms: number;"
        } else {
            "expires_at_ms: bigint;"
        }));
        assert!(text.contains(if json {
            "body: string;"
        } else {
            "body: Uint8Array;"
        }));
        assert!(!text.contains("RiftResult"));
        let path = dir.join("web.d.ts");
        fs::write(&path, text).unwrap();
        check_typescript(&path);
    }
}

#[test]
fn file_output_is_preserved_on_type_errors() {
    let dir = TestDir::with_files(
        "ts-types-out",
        &[("app.rift", "module app\ntype Id = nominal I64\n")],
    );
    let path = dir.join("types.d.ts");
    let mut cmd = command();
    cmd.arg(&dir).arg("-o").arg(&path);
    assert!(stdout(cmd.output().unwrap()).is_empty());
    let saved = fs::read_to_string(&path).unwrap();
    assert_eq!(saved, "export type Id = bigint;\n");
    fs::write(
        dir.join("app.rift"),
        "module app\nfunction broken() -> Text { return 1 }\n",
    )
    .unwrap();
    let failed = cmd.output().unwrap();
    assert!(!failed.status.success());
    assert!(failed.stdout.is_empty());
    let stderr = String::from_utf8(failed.stderr).unwrap();
    assert!(
        stderr.contains("app.rift:") && stderr.contains("error["),
        "{stderr}"
    );
    assert_eq!(fs::read_to_string(path).unwrap(), saved);
}

#[test]
fn locked_types_keep_distinct_names_and_references() {
    let dir = TestDir::with_files(
        "ts-types-package",
        &[
            ("dep/dep.rift", "module dep\ntype Id = nominal Text\n"),
            (
                "app/app.rift",
                "module app\nimport dep\ntype Id = nominal I64\ntype Both = record { local: Id, foreign: dep.Id }\n",
            ),
        ],
    );
    let app = dir.join("app");
    rift::pkg::init(&app, Some("app")).unwrap();
    rift::pkg::add(&app, "dep", "../dep").unwrap();
    let text = stdout(command().arg(&app).output().unwrap());
    assert!(text.contains("export type app_Id = bigint;"));
    assert!(text.contains("export type dep_Id = string;"));
    assert!(text.contains("local: app_Id;\n  foreign: dep_Id;"));
}

#[test]
fn generated_helpers_and_type_parameters_do_not_hide_project_types() {
    let dir = TestDir::with_files(
        "ts-types-names",
        &[(
            "app.rift",
            "module app
type RiftResult = nominal Text
type Record = nominal Bool
type Data<Record> = record { input: Record, items: List<Record>, result: Result<RiftResult, Json> }
",
        )],
    );
    let text = stdout(command().arg(&dir).output().unwrap());
    assert!(text.contains("export interface Data<Record$>"));
    assert!(text.contains("result: RiftResult<app_RiftResult, prelude_Json>;"));
    assert!(text.contains("\ntype prelude_Json ="));
    let path = dir.join("types.d.ts");
    fs::write(&path, text).unwrap();
    check_typescript(&path);
}

#[test]
fn generic_json_maps_keep_the_rift_key_kind() {
    let dir = TestDir::with_files(
        "ts-types-map-keys",
        &[(
            "app.rift",
            "module app
type Dictionary<K> = record { items: Map<K, Bool> }
type Wrapped<T> = union { With(Dictionary<T>) }
type Data = record { text: Wrapped<Text>, bytes: Wrapped<Bytes>, integers: Dictionary<I64> }
",
        )],
    );
    let text = stdout(command().arg("--json").arg(&dir).output().unwrap());
    assert!(text.contains("text: Wrapped<string, true>;"));
    assert!(text.contains("bytes: Wrapped<string, false>;"));
    assert!(text.contains("integers: Dictionary<number, false>;"));
    fs::write(dir.join("maps.d.ts"), text).unwrap();
    let client = dir.join("client.ts");
    fs::write(
        &client,
        "import type { Data } from './maps';
const data: Data = {
  text: { tag: 'With', value: { items: { example: true } } },
  bytes: { tag: 'With', value: { items: [['example', false]] } },
  integers: { items: [[1, true]] }
};
",
    )
    .unwrap();
    check_typescript(&client);
}
