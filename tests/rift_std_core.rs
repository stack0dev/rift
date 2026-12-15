mod common;

use common::TestDir;
use std::path::{Path, PathBuf};
use std::process::Command;

const PACKAGE: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/packages/rift-std");

fn core_module_paths() -> Vec<PathBuf> {
    let root = Path::new(PACKAGE);
    vec![
        root.join("std_time.rift"),
        root.join("std_url.rift"),
        root.join("std_path.rift"),
        root.join("std_cli.rift"),
    ]
}

fn cli(command: &str, paths: &[&Path]) -> String {
    let output = common::bounded("rift standard library check", || {
        Command::new(env!("CARGO_BIN_EXE_rift"))
            .arg(command)
            .args(paths)
            .output()
            .unwrap()
    });
    let report = String::from_utf8(output.stdout).unwrap();
    assert!(
        output.status.success(),
        "{report}\n{}",
        String::from_utf8_lossy(&output.stderr)
    );
    report
}

fn check_with_core(label: &str, body: &str) {
    let dir = TestDir::with_files(label, &[("suite.rift", body)]);
    let suite = dir.join("suite.rift");
    let mods = core_module_paths();
    let mut paths: Vec<&Path> = mods.iter().map(PathBuf::as_path).collect();
    paths.push(suite.as_path());
    let report = cli("check", &paths);
    assert!(report.contains("0 error(s), 0 lint(s), 0 of "), "{report}");
    assert!(report.contains("example(s) failed"), "{report}");
}

#[test]
fn core_modules_check_cleanly_and_manifest_installs() {
    let mods = core_module_paths();
    let mod_refs: Vec<&Path> = mods.iter().map(PathBuf::as_path).collect();
    let report = cli("check", &mod_refs);
    assert!(report.contains("0 error(s), 0 lint(s), 0 of "), "{report}");
    assert!(report.contains("example(s) failed"), "{report}");

    // Verify rift.json is accepted by `rift pkg add` in a consumer project.
    let project = TestDir::new("rift-std-pkg");
    let store = TestDir::new("rift-std-store");
    let init = Command::new(env!("CARGO_BIN_EXE_rift"))
        .args(["pkg", "init"])
        .env("RIFT_STORE_DIR", &store)
        .current_dir(&project)
        .output()
        .unwrap();
    assert!(
        init.status.success(),
        "{}\n{}",
        String::from_utf8_lossy(&init.stdout),
        String::from_utf8_lossy(&init.stderr)
    );
    let add = Command::new(env!("CARGO_BIN_EXE_rift"))
        .args(["pkg", "add", "rift-std", PACKAGE])
        .env("RIFT_STORE_DIR", &store)
        .current_dir(&project)
        .output()
        .unwrap();
    assert!(
        add.status.success(),
        "{}\n{}",
        String::from_utf8_lossy(&add.stdout),
        String::from_utf8_lossy(&add.stderr)
    );
}

#[test]
fn std_time_round_trips_the_partial_days_at_both_i64_limits() {
    check_with_core(
        "std-time-limits",
        r#"module time_limits
import std_time

function endpoints() -> Bool
example endpoints()
{
  const first = std_time.DateTime { year: -292275055, month: 5, day: 16, hour: 16, minute: 47, second: 4, ms: 192 }
  const last = std_time.DateTime { year: 292278994, month: 8, day: 17, hour: 7, minute: 12, second: 55, ms: 807 }
  const err: Result<I64, Text> = Err("timestamp out of I64 range")
  return std_time.from_unix_ms(-9223372036854775808) == first &&
    std_time.from_unix_ms(9223372036854775807) == last &&
    std_time.to_unix_ms(first) == Ok(-9223372036854775808) &&
    std_time.to_unix_ms(last) == Ok(9223372036854775807) &&
    std_time.to_unix_ms(std_time.DateTime { ..first, ms: 191 }) == err &&
    std_time.to_unix_ms(std_time.DateTime { ..first, day: 15 }) == err &&
    std_time.to_unix_ms(std_time.DateTime { ..last, ms: 808 }) == err &&
    std_time.to_unix_ms(std_time.DateTime { ..last, day: 18 }) == err
}

function round_trips() -> Bool
example round_trips()
{
  for ms in [-9223372036854775807, -9223372036828800001, -9223372036828800000,
             -62167219200001, -62167219200000, -86400001, -86400000, -1, 0, 1,
             86400000, 253402300799999, 9223372036828800000, 9223372036854775806] {
    if std_time.to_unix_ms(std_time.from_unix_ms(ms)) != Ok(ms) { return false }
  }
  return true
}
"#,
    );
}

#[test]
fn std_time_checks_every_digit_and_truncates_the_fraction() {
    check_with_core(
        "std-time-digits",
        r#"module time_digits
import std_time

function invalid_digits() -> Bool
example invalid_digits()
{
  const valid = "2024-02-29T23:59:59+01:30"
  for i in [0, 1, 2, 3, 5, 6, 8, 9, 11, 12, 14, 15, 17, 18, 20, 21, 23, 24] {
    for bad in ["/", ":", "９", "é"] {
      const text = text_slice(valid, 0, i) + bad + text_slice(valid, i + 1, text_length(valid))
      if std_time.parse_rfc3339(text) != Err("expected digit in timestamp") { return false }
    }
  }
  return true
}

function long_fraction() -> Bool
example long_fraction()
{
  var fraction = "9"
  while text_length(fraction) < 100000 { fraction = fraction + fraction }
  const prefix = "1970-01-01T00:00:00.123" + fraction
  return std_time.parse_rfc3339(prefix + "Z") == Ok(123) &&
    std_time.parse_rfc3339(prefix + "xZ") == Err("invalid timezone indicator") &&
    std_time.parse_rfc3339(prefix + "+05:30") == Ok(-19799877)
}
"#,
    );
}

#[test]
fn std_time_calendar_rfc3339_http_date_and_durations() {
    check_with_core(
        "std-time-suite",
        r#"module time_suite
import std_time

function is_err(r: Result<I64, Text>) -> Bool {
  return match r { Ok(_) => false Err(_) => true }
}

function epoch_and_pre_1970() -> Bool
example epoch_and_pre_1970()
{
  const epoch = std_time.from_unix_ms(0)
  const before = std_time.from_unix_ms(-1)
  const day_before = std_time.from_unix_ms(-86400000)
  const moon_ms = std_time.to_unix_ms(std_time.DateTime { year: 1969, month: 7, day: 20, hour: 20, minute: 17, second: 40, ms: 0 })
  const y1900_ms = std_time.to_unix_ms(std_time.DateTime { year: 1900, month: 3, day: 1, hour: 0, minute: 0, second: 0, ms: 0 })
  const y1900_ok = match y1900_ms {
    Ok(ms) => std_time.from_unix_ms(ms) == std_time.DateTime { year: 1900, month: 3, day: 1, hour: 0, minute: 0, second: 0, ms: 0 } &&
      std_time.from_unix_ms(ms - 1) == std_time.DateTime { year: 1900, month: 2, day: 28, hour: 23, minute: 59, second: 59, ms: 999 }
    Err(_) => false
  }
  const moon_ok = match moon_ms {
    Ok(ms) => ms == -14182940000 && std_time.from_unix_ms(ms).year == 1969 && std_time.from_unix_ms(ms).month == 7 && std_time.from_unix_ms(ms).day == 20
    Err(_) => false
  }
  return epoch == std_time.DateTime { year: 1970, month: 1, day: 1, hour: 0, minute: 0, second: 0, ms: 0 } &&
    before == std_time.DateTime { year: 1969, month: 12, day: 31, hour: 23, minute: 59, second: 59, ms: 999 } &&
    day_before == std_time.DateTime { year: 1969, month: 12, day: 31, hour: 0, minute: 0, second: 0, ms: 0 } &&
    std_time.to_unix_ms(before) == Ok(-1) &&
    std_time.weekday(0) == 4 &&
    std_time.weekday(-86400000) == 3 &&
    std_time.weekday(86400000 * 3) == 0 &&
    moon_ok && y1900_ok
}

function leap_years_and_validation() -> Bool
example leap_years_and_validation()
{
  const y2000 = std_time.parse_rfc3339("2000-02-29T00:00:00Z")
  const y2024 = std_time.parse_rfc3339("2024-02-29T23:59:59.999Z")
  const y2000_ok = match y2000 {
    Ok(ms) => std_time.format_rfc3339_ms(ms) == "2000-02-29T00:00:00Z" && std_time.weekday(ms) == 2
    Err(_) => false
  }
  const y2024_ok = match y2024 {
    Ok(ms) => std_time.format_rfc3339_ms(ms) == "2024-02-29T23:59:59.999Z" && std_time.weekday(ms) == 4
    Err(_) => false
  }
  return std_time.is_leap_year(2000) &&
    std_time.is_leap_year(2024) &&
    !std_time.is_leap_year(1900) &&
    !std_time.is_leap_year(2100) &&
    std_time.days_in_month(2000, 2) == 29 &&
    std_time.days_in_month(1900, 2) == 28 &&
    std_time.days_in_month(2024, 2) == 29 &&
    std_time.days_in_month(2024, 0) == 0 &&
    y2000_ok && y2024_ok &&
    is_err(std_time.parse_rfc3339("1900-02-29T00:00:00Z")) &&
    is_err(std_time.parse_rfc3339("2023-02-29T00:00:00Z")) &&
    is_err(std_time.parse_rfc3339("2024-04-31T00:00:00Z")) &&
    is_err(std_time.parse_rfc3339("2024-13-01T00:00:00Z")) &&
    is_err(std_time.parse_rfc3339("2024-01-01T24:00:00Z")) &&
    is_err(std_time.parse_rfc3339("2024-01-01T00:60:00Z")) &&
    is_err(std_time.parse_rfc3339("2024-01-01T00:00:60Z")) &&
    is_err(std_time.parse_rfc3339("2024-01-01T00:00:00")) &&
    is_err(std_time.parse_rfc3339("2024-01-01T00:00:00+24:00")) &&
    is_err(std_time.parse_rfc3339("2024-01-01T00:00:00-00:60")) &&
    is_err(std_time.parse_rfc3339("2024-01-01T00:00:00.Z")) &&
    is_err(std_time.parse_rfc3339("not-a-date")) &&
    is_err(std_time.to_unix_ms(std_time.DateTime { year: 999999999999, month: 1, day: 1, hour: 0, minute: 0, second: 0, ms: 0 }))
}

function offsets_fractions_http_and_durations() -> Bool
example offsets_fractions_http_and_durations()
{
  const plus_off = std_time.parse_rfc3339("2024-06-15T15:30:00+05:30")
  const minus_off = std_time.parse_rfc3339("2024-06-15 04:00:00-06:00")
  const utc_ref = std_time.parse_rfc3339("2024-06-15t10:00:00z")
  const f1 = std_time.parse_rfc3339("2024-06-15T10:00:00.5Z")
  const f2 = std_time.parse_rfc3339("2024-06-15T10:00:00.05Z")
  const f6 = std_time.parse_rfc3339("2024-06-15T10:00:00.123999Z")
  const frac_ok = match utc_ref {
    Ok(base) => f1 == Ok(base + 500) &&
      f2 == Ok(base + 50) &&
      f6 == Ok(base + 123) &&
      std_time.format_rfc3339_ms(base + 50) == "2024-06-15T10:00:00.050Z" &&
      std_time.format_http_date(base) == "Sat, 15 Jun 2024 10:00:00 GMT"
    Err(_) => false
  }
  const d = std_time.ms_of_days(1) + std_time.ms_of_hours(2) + std_time.ms_of_minutes(3) + std_time.ms_of_seconds(4)
  return plus_off == utc_ref &&
    minus_off == utc_ref &&
    frac_ok &&
    std_time.format_http_date(0) == "Thu, 01 Jan 1970 00:00:00 GMT" &&
    std_time.format_http_date(-86400000) == "Wed, 31 Dec 1969 00:00:00 GMT" &&
    std_time.format_duration(d) == "1d 2h 3m 4s" &&
    std_time.format_duration(d + 7) == "1d 2h 3m 4s 7ms" &&
    std_time.format_duration(250) == "250ms" &&
    std_time.format_duration(0) == "0ms" &&
    std_time.format_duration(-61005) == "-1m 1s 5ms" &&
    std_time.format_duration(-9223372036854775808) != ""
}
"#,
    );
}

#[test]
fn std_url_parse_format_query_and_resolve() {
    check_with_core(
        "std-url-suite",
        r##"module url_suite
import std_url

function is_err(r: Result<std_url.Url, Text>) -> Bool {
  return match r { Ok(_) => false Err(_) => true }
}

function parse_format_and_ports() -> Bool
example parse_format_and_ports()
{
  const full = std_url.parse("HTTPS://alice:s3cr3t@Example.COM:8443/v1/items?limit=10&tag=a#sec1")
  const ipv6 = std_url.parse("ws://[::1]:9000/live?token=abc")
  const pg = std_url.parse("postgres://dbuser@db.internal/appdb?sslmode=require")
  const file_u = std_url.parse("file:///var/data/report.csv")
  const full_ok = match full {
    Ok(u) => u.scheme == "https" &&
      u.userinfo == Some("alice:s3cr3t") &&
      u.host == "example.com" &&
      u.port == Some(8443) &&
      u.path == "/v1/items" &&
      u.query == Some("limit=10&tag=a") &&
      u.fragment == Some("sec1") &&
      std_url.effective_port(u) == Some(8443) &&
      std_url.format(u) == "https://alice:s3cr3t@example.com:8443/v1/items?limit=10&tag=a#sec1"
    Err(_) => false
  }
  const ipv6_ok = match ipv6 {
    Ok(u) => u.host == "::1" &&
      u.port == Some(9000) &&
      std_url.effective_port(u) == Some(9000) &&
      std_url.format(u) == "ws://[::1]:9000/live?token=abc"
    Err(_) => false
  }
  const pg_ok = match pg {
    Ok(u) => u.port == None && std_url.effective_port(u) == Some(5432) && u.userinfo == Some("dbuser")
    Err(_) => false
  }
  const file_ok = match file_u {
    Ok(u) => u.scheme == "file" && u.host == "" && u.path == "/var/data/report.csv" && std_url.effective_port(u) == None && std_url.format(u) == "file:///var/data/report.csv"
    Err(_) => false
  }
  const http_def = match std_url.parse("http://example.com") {
    Ok(u) => std_url.effective_port(u) == Some(80) && std_url.format(u) == "http://example.com"
    Err(_) => false
  }
  const wss_def = match std_url.parse("wss://example.com/ws") {
    Ok(u) => std_url.effective_port(u) == Some(443)
    Err(_) => false
  }
  const ftp_def = match std_url.parse("ftp://files.example.com") {
    Ok(u) => std_url.effective_port(u) == Some(21)
    Err(_) => false
  }
  const ssh_def = match std_url.parse("ssh://git.example.com") {
    Ok(u) => std_url.effective_port(u) == Some(22)
    Err(_) => false
  }
  return full_ok && ipv6_ok && pg_ok && file_ok && http_def && wss_def && ftp_def && ssh_def &&
    is_err(std_url.parse("")) &&
    is_err(std_url.parse("not a url")) &&
    is_err(std_url.parse("1http://example.com")) &&
    is_err(std_url.parse("http://")) &&
    is_err(std_url.parse("http://example.com:0/")) &&
    is_err(std_url.parse("http://example.com:65536/")) &&
    is_err(std_url.parse("http://example.com:abc/")) &&
    is_err(std_url.parse("http://[::1/")) &&
    is_err(std_url.parse("http://::1/")) &&
    is_err(std_url.parse("http://example.com/a\nb"))
}

function query_helpers() -> Bool
example query_helpers()
{
  const parsed = std_url.parse_query("?name=Ada+Lovelace&msg=caf%C3%A9%20100%25&tag=a&tag=b&bare&&k=x=y")
  const formatted = std_url.format_query([
    std_url.QueryParam { key: "q", value: "hello world" },
    std_url.QueryParam { key: "utf8", value: "café" }
  ])
  const roundtrip = std_url.parse_query(formatted)
  return std_url.query_get(parsed, "name") == Some("Ada Lovelace") &&
    std_url.query_get(parsed, "msg") == Some("café 100%") &&
    std_url.query_get(parsed, "tag") == Some("a") &&
    std_url.query_get_all(parsed, "tag") == ["a", "b"] &&
    std_url.query_get(parsed, "bare") == Some("") &&
    std_url.query_get(parsed, "k") == Some("x=y") &&
    std_url.query_get(parsed, "missing") == None &&
    formatted == "q=hello%20world&utf8=caf%C3%A9" &&
    std_url.query_get(roundtrip, "q") == Some("hello world") &&
    std_url.query_get(roundtrip, "utf8") == Some("café")
}

function resolve_cases() -> Bool
example resolve_cases()
{
  const base = match std_url.parse("https://example.com/a/b/c?old=1#h") {
    Ok(u) => u
    Err(_) => { return false }
  }
  const r1 = match std_url.resolve(base, "../d") {
    Ok(u) => std_url.format(u) == "https://example.com/a/d"
    Err(_) => false
  }
  const r2 = match std_url.resolve(base, "/abs/path") {
    Ok(u) => std_url.format(u) == "https://example.com/abs/path"
    Err(_) => false
  }
  const r3 = match std_url.resolve(base, "?q=1") {
    Ok(u) => std_url.format(u) == "https://example.com/a/b/c?q=1"
    Err(_) => false
  }
  const r4 = match std_url.resolve(base, "#newfrag") {
    Ok(u) => std_url.format(u) == "https://example.com/a/b/c?old=1#newfrag"
    Err(_) => false
  }
  const r5 = match std_url.resolve(base, "http://other.test:8080/x/../y") {
    Ok(u) => std_url.format(u) == "http://other.test:8080/y"
    Err(_) => false
  }
  const r6 = match std_url.resolve(base, "//cdn.example.com/img/logo.png") {
    Ok(u) => std_url.format(u) == "https://cdn.example.com/img/logo.png"
    Err(_) => false
  }
  const r7 = match std_url.resolve(base, "../../../../top") {
    Ok(u) => std_url.format(u) == "https://example.com/top"
    Err(_) => false
  }
  return r1 && r2 && r3 && r4 && r5 && r6 && r7 &&
    is_err(std_url.resolve(base, "bad url with space"))
}
"##,
    );
}

#[test]
fn std_path_operations_and_safe_join() {
    check_with_core(
        "std-path-suite",
        r#"module path_suite
import std_path

function is_err(r: Result<Text, Text>) -> Bool {
  return match r { Ok(_) => false Err(_) => true }
}

function path_operations() -> Bool
example path_operations()
{
  return std_path.is_abs("/") &&
    std_path.is_abs("/a/b") &&
    !std_path.is_abs("a/b") &&
    !std_path.is_abs("") &&
    std_path.normalize("/a//b/./c/../d/") == "/a/b/d" &&
    std_path.normalize("/../../a") == "/a" &&
    std_path.normalize("a/../../b") == "../b" &&
    std_path.normalize("a/b/../..") == "." &&
    std_path.normalize("///") == "/" &&
    std_path.join("/usr/local", "bin/rift") == "/usr/local/bin/rift" &&
    std_path.join("/usr/local", "/etc/hosts") == "/etc/hosts" &&
    std_path.join("a/b", "../c") == "a/c" &&
    std_path.basename("/a/b/c.txt") == "c.txt" &&
    std_path.basename("/a/b/") == "b" &&
    std_path.basename("/") == "/" &&
    std_path.basename("///") == "/" &&
    std_path.dirname("/a/b/c.txt") == "/a/b" &&
    std_path.dirname("/a//b/") == "/a" &&
    std_path.dirname("/solo") == "/" &&
    std_path.dirname("/") == "/" &&
    std_path.dirname("solo.txt") == "." &&
    std_path.extension("archive.tar.gz") == Some("gz") &&
    std_path.extension(".gitignore") == None &&
    std_path.extension("/dir/.gitignore") == None &&
    std_path.extension("/dir/.env.local") == Some("local") &&
    std_path.extension("README") == None &&
    std_path.extension("trailing.") == None &&
    std_path.stem("archive.tar.gz") == "archive.tar" &&
    std_path.stem(".gitignore") == ".gitignore" &&
    std_path.stem("/dir/.env.local") == ".env" &&
    std_path.stem("README") == "README" &&
    std_path.with_extension("/a/b/report.txt", "pdf") == "/a/b/report.pdf" &&
    std_path.with_extension("/a/b/report.txt", ".pdf") == "/a/b/report.pdf" &&
    std_path.with_extension("/a/b/report.txt", "") == "/a/b/report" &&
    std_path.with_extension("archive.tar.gz", "bz2") == "archive.tar.bz2" &&
    std_path.with_extension("/a/b/.gitignore", "bak") == "/a/b/.gitignore.bak" &&
    std_path.split_components("/a/b/c") == ["/", "a", "b", "c"] &&
    std_path.split_components("/") == ["/"] &&
    std_path.split_components("a/b/") == ["a", "b"] &&
    std_path.split_components("") == []
}

function safe_join_security() -> Bool
example safe_join_security()
{
  const nul_path = "a" + text_of_codes([0]) + "b"
  return std_path.safe_join("/srv/static", "css/main.css") == Ok("/srv/static/css/main.css") &&
    std_path.safe_join("/srv/static/", "a/b/../c.txt") == Ok("/srv/static/a/c.txt") &&
    std_path.safe_join("/srv/static", ".") == Ok("/srv/static") &&
    is_err(std_path.safe_join("/srv/static", "../../etc/passwd")) &&
    is_err(std_path.safe_join("/srv/static", "a/../../etc/passwd")) &&
    is_err(std_path.safe_join("/srv/static", "..")) &&
    is_err(std_path.safe_join("/srv/static", "/etc/passwd")) &&
    is_err(std_path.safe_join("/srv/static", "sub\\file.txt")) &&
    is_err(std_path.safe_join("/srv/static", nul_path)) &&
    is_err(std_path.safe_join("", "file.txt")) &&
    is_err(std_path.safe_join("/srv/static", ""))
}
"#,
    );
}

#[test]
fn std_cli_parsing_accessors_errors_and_help() {
    check_with_core(
        "std-cli-suite",
        r#"module cli_suite
import std_cli

function make_spec() -> std_cli.CliSpec {
  return std_cli.CliSpec {
    name: "mytool",
    summary: "Process project files",
    options: [
      std_cli.OptionSpec { name: "verbose", short: Some("v"), takes_value: false, help: "Enable verbose output" },
      std_cli.OptionSpec { name: "force", short: Some("f"), takes_value: false, help: "Overwrite outputs" },
      std_cli.OptionSpec { name: "color", short: None, takes_value: false, help: "Colorized logs" },
      std_cli.OptionSpec { name: "output", short: Some("o"), takes_value: true, help: "Output file" },
      std_cli.OptionSpec { name: "port", short: Some("p"), takes_value: true, help: "Listen port" },
      std_cli.OptionSpec { name: "tag", short: Some("t"), takes_value: true, help: "Repeatable tag" }
    ]
  }
}

function is_err(r: Result<std_cli.ParsedArgs, Text>) -> Bool {
  return match r { Ok(_) => false Err(_) => true }
}

function parse_all_forms() -> Bool
example parse_all_forms()
{
  const spec = make_spec()
  const r = std_cli.parse_args(spec, [
    "-vf",
    "--color",
    "--no-color",
    "-o", "first.txt",
    "-osecond.txt",
    "--port=8080",
    "-t", "alpha",
    "--tag", "beta",
    "pos1",
    "--",
    "--unknown-after-sep",
    "-z"
  ])
  const ok = match r {
    Ok(p) => std_cli.has_flag(p, "verbose") &&
      std_cli.has_flag(p, "force") &&
      !std_cli.has_flag(p, "color") &&
      !std_cli.has_flag(p, "missing") &&
      std_cli.get_text(p, "output") == Some("second.txt") &&
      std_cli.get_all(p, "output") == ["first.txt", "second.txt"] &&
      std_cli.get_all(p, "tag") == ["alpha", "beta"] &&
      std_cli.get_text_or(p, "output", "def") == "second.txt" &&
      std_cli.get_text_or(p, "absent", "def") == "def" &&
      std_cli.get_int(p, "port") == Ok(Some(8080)) &&
      std_cli.get_int(p, "absent") == Ok(None) &&
      std_cli.positionals(p) == ["pos1", "--unknown-after-sep", "-z"]
    Err(_) => false
  }
  const bad_int_ok = match std_cli.parse_args(spec, ["--port", "notanint"]) {
    Ok(p) => match std_cli.get_int(p, "port") { Ok(_) => false Err(_) => true }
    Err(_) => false
  }
  const dash_pos_ok = match std_cli.parse_args(spec, ["-"]) {
    Ok(p) => std_cli.positionals(p) == ["-"]
    Err(_) => false
  }
  const help = std_cli.format_help(spec)
  return ok && bad_int_ok && dash_pos_ok &&
    is_err(std_cli.parse_args(spec, ["--unknown"])) &&
    is_err(std_cli.parse_args(spec, ["-x"])) &&
    is_err(std_cli.parse_args(spec, ["--port"])) &&
    is_err(std_cli.parse_args(spec, ["-p"])) &&
    is_err(std_cli.parse_args(spec, ["--verbose=true"])) &&
    is_err(std_cli.parse_args(spec, ["--no-port"])) &&
    is_err(std_cli.parse_args(spec, ["--no-unknown"])) &&
    text_contains(help, "mytool - Process project files") &&
    text_contains(help, "-v, --verbose") &&
    text_contains(help, "-p, --port <VAL>") &&
    text_contains(help, "--color")
}
"#,
    );
}

#[test]
fn std_cli_parse_program_and_now_rfc3339_run() {
    let dir = TestDir::with_files(
        "std-cli-run",
        &[(
            "main.rift",
            r#"module app
import std_cli
import std_time

function main() -> Result<Unit, Text>
effects { env, clock, io }
{
  const spec = std_cli.CliSpec {
    name: "demo",
    summary: "Demo",
    options: [
      std_cli.OptionSpec { name: "verbose", short: Some("v"), takes_value: false, help: "Verbose" },
      std_cli.OptionSpec { name: "count", short: Some("n"), takes_value: true, help: "Count" }
    ]
  }
  const parsed = std_cli.parse_program(spec)?
  const count = match std_cli.get_int(parsed, "count")? {
    Some(n) => n
    None => 0
  }
  const ts = std_time.now_rfc3339()
  const _ = std_time.parse_rfc3339(ts)?
  const flag_str = if std_cli.has_flag(parsed, "verbose") { "yes" } else { "no" }
  print(flag_str + ":" + text_of_int(count) + ":" + text_join(std_cli.positionals(parsed), ","))
  return Ok(())
}
"#,
        )],
    );
    let mods = core_module_paths();
    let main_file = dir.join("main.rift");
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_rift"));
    cmd.arg("run");
    for m in &mods {
        cmd.arg(m);
    }
    cmd.arg(&main_file)
        .args(["--", "-v", "--count=42", "file1.txt", "file2.txt"]);
    let output = cmd.output().unwrap();
    let stdout = String::from_utf8(output.stdout).unwrap();
    assert!(
        output.status.success(),
        "{stdout}\n{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(stdout.trim(), "yes:42:file1.txt,file2.txt");
}
