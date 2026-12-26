//! End-to-end integration tests for the batteries-included `rift-web` modules:
//! `web_query`, `web_cache`, `web_jobs`, `web_mail`, and `web_storage`.

mod common;

use common::TestDir;
use std::io::{Read, Write};
use std::net::TcpListener;
use std::path::Path;
use std::process::Command;
use std::sync::{Arc, Mutex};

const PACKAGE: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/packages/rift-web");

fn rift() -> Command {
    Command::new(env!("CARGO_BIN_EXE_rift"))
}

fn run_rift_project(dir: &Path) -> String {
    let out = common::bounded("rift run batteries test", || {
        rift().arg("run").arg(dir).output().unwrap()
    });
    let stdout = String::from_utf8(out.stdout).unwrap();
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        out.status.success(),
        "rift run failed:\nstdout:\n{stdout}\nstderr:\n{stderr}"
    );
    stdout
}

fn copy_pkg_files(dst: &Path) {
    for name in [
        "web_db.rift",
        "web_auth.rift",
        "web_sqlite.rift",
        "web_client.rift",
        "web_query.rift",
        "web_cache.rift",
        "web_jobs.rift",
        "web_mail.rift",
        "web_storage.rift",
    ] {
        let src = Path::new(PACKAGE).join(name);
        std::fs::copy(&src, dst.join(name)).unwrap();
    }
}

#[test]
fn rift_web_package_checks_with_zero_errors_lints_and_failed_examples() {
    let out = common::bounded("rift check packages/rift-web", || {
        rift().args(["check", PACKAGE]).output().unwrap()
    });
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "{stdout}\n{stderr}");
    assert!(stdout.contains("0 error(s), 0 lint(s)"), "{stdout}");
    assert!(stdout.contains("0 fail"), "{stdout}");
}

#[test]
fn query_builder_cache_and_sqlite_job_queue_work_end_to_end() {
    let dir = TestDir::new("rift-web-query-cache-jobs");
    copy_pkg_files(&dir);
    std::fs::write(
        dir.join("main.rift"),
        r#"module main
import web_auth
import web_cache
import web_db
import web_jobs
import web_query
import web_sqlite

type SeedRow = record {
  tenant: Text
  title: Text
  priority: I64
}

function db_ok<T>(r: Result<T, web_db.DbError>) -> Result<T, Text> {
  match r {
    Ok(v) => return Ok(v)
    Err(e) => return Err(web_db.format_error(e))
  }
}

function main() -> Result<Unit, Text>
effects { ffi, io, clock }
{
  // 1. web_query: DDL, tenant-scoped CRUD, pagination, injection & unsafe guards
  const conn = db_ok<web_sqlite.SqliteConn>(web_sqlite.open_memory())?
  const schema = web_query.TableSchema {
    name: "tasks",
    columns: [
      web_query.pk_col("id", web_query.ColType.Int),
      web_query.col("tenant_id", web_query.ColType.Text),
      web_query.col("title", web_query.ColType.Text),
      web_query.col("priority", web_query.ColType.Int),
    ],
  }
  const ddl = db_ok<Text>(web_query.create_table_sql(schema, false))?
  const idx = db_ok<Text>(web_query.create_index_sql("idx_tasks_tenant", "tasks", ["tenant_id", "priority"], false))?
  const _ = db_ok<Unit>(web_sqlite.exec_script(conn, ddl + "; " + idx + ";"))?

  const seeds: List<SeedRow> = [
    SeedRow { tenant: "t1", title: "Alpha", priority: 1 },
    SeedRow { tenant: "t1", title: "Beta", priority: 2 },
    SeedRow { tenant: "t1", title: "Gamma", priority: 3 },
    SeedRow { tenant: "t2", title: "Secret", priority: 9 },
  ]
  for item in seeds {
    const _ = db_ok<web_db.QueryResult>(web_query.run_insert_sqlite(conn, "tasks", [
      web_query.field("tenant_id", web_db.SqlValue.Text(item.tenant)),
      web_query.field("title", web_db.SqlValue.Text(item.title)),
      web_query.field("priority", web_db.SqlValue.Int(item.priority)),
    ], ["id"]))?
  }

  const scope = web_auth.TenantScope { tenant_id: "t1", actor_id: "u1", role: "admin" }
  const base_q = web_query.for_tenant(web_query.from("tasks"), scope)
  const total = db_ok<I64>(web_query.run_count_sqlite(conn, base_q))?
  if total != 3 { return Err("expected 3 tenant rows, got " + text_of_int(total)) }
  const meta = web_query.page_meta(1, 2, total)
  if meta.total_pages != 2 || !meta.has_next || meta.has_prev { return Err("bad page_meta") }

  const page_q = web_query.paginate(web_query.order_by(web_query.columns(base_q, ["id", "title"]), "priority", true), 1, 2)
  const rows = db_ok<List<web_db.Row>>(web_query.run_select_sqlite(conn, page_q))?
  if list_length<web_db.Row>(rows) != 2 { return Err("expected 2 paginated rows") }
  const top_title = db_ok<Text>(web_db.row_text(rows[0], "title"))?
  if top_title != "Gamma" { return Err("expected Gamma first, got " + top_title) }

  // Update & delete scoped to tenant
  const upd_q = web_query.where_eq(base_q, "title", web_db.SqlValue.Text("Alpha"))
  const upd_res = db_ok<web_db.QueryResult>(web_query.run_update_sqlite(conn, upd_q, [web_query.field("priority", web_db.SqlValue.Int(99))], []))?
  if upd_res.rows_affected != 1 { return Err("expected 1 updated row") }
  const del_q = web_query.where_eq(base_q, "title", web_db.SqlValue.Text("Beta"))
  const del_n = db_ok<I64>(web_query.run_delete_sqlite(conn, del_q))?
  if del_n != 1 { return Err("expected 1 deleted row") }

  // 2. web_cache: remember, TTL expiry, LRU eviction, JSON helpers
  const cache = web_cache.new_cache(web_cache.CacheConfig { max_entries: 2, default_ttl_ms: 1000 })
  const v1 = web_cache.remember(cache, "user:1", 500, 100, fn() -> Result<Text, Text> { return Ok("alice") })?
  const v2 = web_cache.remember(cache, "user:1", 500, 200, fn() -> Result<Text, Text> { return Err("should not run") })?
  if v1 != "alice" || v2 != "alice" { return Err("cache remember mismatch") }
  web_cache.set_json(cache, "cfg", Json.Int(42), 500, 210)
  const jv = web_cache.get_json(cache, "cfg", 250)?
  if jv != Some(Json.Int(42)) { return Err("cache json mismatch") }
  if web_cache.prune(cache, 900) != 2 { return Err("expected 2 pruned cache entries") }
  web_cache.close_cache(cache)

  // 3. web_jobs: enqueue, delayed run_at, retry backoff, dead-letter, retry_dead, cron
  const _ = db_ok<Unit>(web_jobs.init_sqlite(conn))?
  const _ = db_ok<I64>(web_jobs.enqueue_sqlite(conn, "emails", "welcome", Json.Text("u1"), 1000, 3, 1000))?
  const j_flaky = db_ok<I64>(web_jobs.enqueue_sqlite(conn, "emails", "invoice", Json.Int(7), 1000, 2, 1000))?

  const ran1 = db_ok<Bool>(web_jobs.run_once_sqlite(conn, "emails", 1000, 500, 5000, fn(job: web_jobs.Job) -> Result<Unit, Text> {
    if job.kind == "welcome" { return Ok(()) }
    return Err("transient smtp error")
  }))?
  if !ran1 { return Err("expected welcome job to run") }

  // First failure of invoice -> backoff 500ms -> due at 1500
  const ran2 = db_ok<Bool>(web_jobs.run_once_sqlite(conn, "emails", 1000, 500, 5000, fn(_job: web_jobs.Job) -> Result<Unit, Text> {
    return Err("boom 1")
  }))?
  if !ran2 { return Err("expected invoice attempt 1") }
  // Not due yet at 1200
  const ran_early = db_ok<Bool>(web_jobs.run_once_sqlite(conn, "emails", 1200, 500, 5000, fn(_job: web_jobs.Job) -> Result<Unit, Text> {
    return Ok(())
  }))?
  if ran_early { return Err("job ran before backoff elapsed") }

  // Second failure at 1600 -> attempts == max_attempts (2) -> dead letter
  const ran3 = db_ok<Bool>(web_jobs.run_once_sqlite(conn, "emails", 1600, 500, 5000, fn(_job: web_jobs.Job) -> Result<Unit, Text> {
    return Err("boom 2")
  }))?
  if !ran3 { return Err("expected invoice attempt 2") }
  const deads = db_ok<List<web_jobs.Job>>(web_jobs.dead_letters_sqlite(conn, "emails", 10))?
  if list_length<web_jobs.Job>(deads) != 1 || deads[0].id != j_flaky || deads[0].last_error != "boom 2" {
    return Err("expected invoice job in dead letters")
  }
  const requeued = db_ok<Bool>(web_jobs.retry_dead_sqlite(conn, j_flaky, 2000))?
  if !requeued { return Err("retry_dead failed") }
  const ran4 = db_ok<Bool>(web_jobs.run_once_sqlite(conn, "emails", 2000, 500, 5000, fn(_job: web_jobs.Job) -> Result<Unit, Text> {
    return Ok(())
  }))?
  if !ran4 { return Err("expected retried job to succeed") }
  const stats = db_ok<web_jobs.QueueStats>(web_jobs.queue_stats_sqlite(conn, "emails"))?
  if stats.completed != 2 || stats.pending != 0 || stats.dead != 0 {
    return Err("unexpected queue stats")
  }

  // Expired claim fencing: Worker A's stale fail/complete must be rejected WHILE Worker B's replacement claim is still running.
  // Also verify a shorter-lease caller cannot prematurely steal Worker A's live 1000ms lease at t=3500.
  const _ = db_ok<I64>(web_jobs.enqueue_sqlite(conn, "fenced", "sync", Json.Null, 3000, 3, 3000))?
  const opt_a = db_ok<Option<web_jobs.Job>>(web_jobs.claim_next_with_lease_sqlite(conn, "fenced", 3000, 1000))?
  match opt_a {
    None => return Err("worker A failed to claim")
    Some(claim_a) => {
      const early_steal = db_ok<Option<web_jobs.Job>>(web_jobs.claim_next_with_lease_sqlite(conn, "fenced", 3500, 100))?
      match early_steal {
        Some(_) => return Err("short-lease worker stole live 1000ms lease early")
        None => {}
      }
      const opt_b = db_ok<Option<web_jobs.Job>>(web_jobs.claim_next_with_lease_sqlite(conn, "fenced", 4500, 1000))?
      match opt_b {
        None => return Err("worker B failed to reclaim expired lease")
        Some(claim_b) => {
          if claim_b.claim_token <= claim_a.claim_token {
            return Err("claim_token did not advance")
          }
          // Try stale Worker A outcomes BEFORE Worker B completes (status is still 'running').
          match web_jobs.fail_sqlite(conn, claim_a, "stale worker A failure", 500, 5000, 4600) {
            Ok(_) => return Err("stale worker A fail_sqlite was not rejected while B running")
            Err(e) => {
              if e.code != "LOST_CLAIM" {
                return Err("expected LOST_CLAIM from stale fail, got " + e.code)
              }
            }
          }
          match web_jobs.complete_sqlite(conn, claim_a, 4600) {
            Ok(_) => return Err("stale worker A complete_sqlite was not rejected while B running")
            Err(e) => {
              if e.code != "LOST_CLAIM" {
                return Err("expected LOST_CLAIM from stale complete, got " + e.code)
              }
            }
          }
          const _ = db_ok<Unit>(web_jobs.complete_sqlite(conn, claim_b, 4700))?
        }
      }
    }
  }
  const fstats = db_ok<web_jobs.QueueStats>(web_jobs.queue_stats_sqlite(conn, "fenced"))?
  if fstats.completed != 1 || fstats.pending != 0 || fstats.running != 0 {
    return Err("stale worker overwrote completed job")
  }

  // Due pending jobs and expired running jobs are claimed in one order, by run_at and then id.
  const late = db_ok<I64>(web_jobs.enqueue_sqlite(conn, "mixed", "late", Json.Null, 300, 3, 0))?
  const expired = db_ok<I64>(web_jobs.enqueue_sqlite(conn, "mixed", "expired", Json.Null, 200, 3, 0))?
  const _ = db_ok<Option<web_jobs.Job>>(web_jobs.claim_next_with_lease_sqlite(conn, "mixed", 200, 50))?
  const early = db_ok<I64>(web_jobs.enqueue_sqlite(conn, "mixed", "early", Json.Null, 100, 3, 0))?
  const tied = db_ok<I64>(web_jobs.enqueue_sqlite(conn, "mixed", "tied", Json.Null, 200, 3, 0))?
  for expected in [early, expired, tied, late] {
    match db_ok<Option<web_jobs.Job>>(web_jobs.claim_next_with_lease_sqlite(conn, "mixed", 400, 1000))? {
      Some(job) => {
        if job.id != expected { return Err("claimed " + job.kind + " out of order") }
      }
      None => return Err("expected a due job in the mixed queue")
    }
  }

  // Verify effectful clock (`now_ms`) and effectful handler (`io`) compile and run through `run_once_with_clock_sqlite`.
  const _ = db_ok<I64>(web_jobs.enqueue_sqlite(conn, "live_clock", "ping", Json.Null, 0, 2, 0))?
  const ran_live = db_ok<Bool>(web_jobs.run_once_with_clock_sqlite(conn, "live_clock", 60000, 100, 1000, now_ms, fn(_j: web_jobs.Job) -> Result<Unit, Text> effects { io } {
    print("LIVE_CLOCK_JOB_OK")
    return Ok(())
  }))?
  if !ran_live {
    return Err("expected live_clock job to run")
  }

  const _closed = web_sqlite.close(conn)
  print("BATTERIES_CORE_OK")
  return Ok(())
}
"#,
    )
    .unwrap();

    let stdout = run_rift_project(&dir);
    assert!(stdout.contains("BATTERIES_CORE_OK"), "{stdout}");
}

#[test]
fn mail_and_storage_local_and_http_s3_work_end_to_end() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let requests: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
    let captured = Arc::clone(&requests);

    // Mock server handles 1 mail POST + 4 S3 calls (PUT, GET, HEAD, DELETE) = 5 requests.
    let server = std::thread::spawn(move || {
        let mut stored_body = Vec::<u8>::new();
        for _ in 0..5 {
            let (mut stream, _) = listener.accept().unwrap();
            stream
                .set_read_timeout(Some(std::time::Duration::from_secs(5)))
                .unwrap();
            let mut raw = Vec::new();
            let mut buf = [0u8; 4096];
            let header_end;
            loop {
                let n = stream.read(&mut buf).unwrap();
                assert!(n > 0);
                raw.extend_from_slice(&buf[..n]);
                if let Some(pos) = raw.windows(4).position(|w| w == b"\r\n\r\n") {
                    header_end = pos + 4;
                    break;
                }
            }
            let head_str = String::from_utf8_lossy(&raw[..header_end]).into_owned();
            let content_len: usize = head_str
                .lines()
                .find_map(|line| {
                    let (k, v) = line.split_once(':')?;
                    if k.eq_ignore_ascii_case("content-length") {
                        v.trim().parse().ok()
                    } else {
                        None
                    }
                })
                .unwrap_or(0);
            while raw.len() < header_end + content_len {
                let n = stream.read(&mut buf).unwrap();
                assert!(n > 0);
                raw.extend_from_slice(&buf[..n]);
            }
            let body = raw[header_end..header_end + content_len].to_vec();
            captured.lock().unwrap().push(head_str.clone());

            let first_line = head_str.lines().next().unwrap_or("");
            if first_line.starts_with("POST /emails ") {
                let resp_body = r#"{"id":"re_12345"}"#;
                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    resp_body.len(),
                    resp_body
                );
                stream.write_all(resp.as_bytes()).unwrap();
            } else if first_line.starts_with("PUT /mybucket/") {
                stored_body = body;
                stream
                    .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")
                    .unwrap();
            } else if first_line.starts_with("GET /mybucket/") {
                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    stored_body.len()
                );
                stream.write_all(resp.as_bytes()).unwrap();
                stream.write_all(&stored_body).unwrap();
            } else if first_line.starts_with("HEAD /mybucket/") {
                stream
                    .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")
                    .unwrap();
            } else if first_line.starts_with("DELETE /mybucket/") {
                stored_body.clear();
                stream
                    .write_all(b"HTTP/1.1 204 No Content\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")
                    .unwrap();
            } else {
                stream
                    .write_all(
                        b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                    )
                    .unwrap();
            }
        }
    });

    let dir = TestDir::new("rift-web-mail-storage");
    copy_pkg_files(&dir);
    let outbox_dir = dir.join("outbox");
    let local_disk_dir = dir.join("disk");
    let main_src = format!(
        r#"module main
import web_mail
import web_storage

function main() -> Result<Unit, Text>
effects {{ fs, net, clock, io }}
{{
  const msg = web_mail.with_html(
    web_mail.email("noreply@rift.dev", "alice@example.com", "Welcome", "Plain body"),
    "<h1>Welcome</h1>"
  )

  // FileDir dev outbox
  const fmailer = web_mail.new_file_mailer({outbox:?})
  const fid = web_mail.send_mail(fmailer, msg, 1700000000)?
  if !file_exists({outbox:?} + "/" + fid + ".json") {{
    return Err("missing outbox file")
  }}

  // HttpApi mailer rejects plaintext HTTP with credentials, and allows explicit credential-free loopback dev delivery
  const rejected_mailer = web_mail.new_http_mailer("http://{addr}/emails", "re_test_key")
  match web_mail.send_mail(rejected_mailer, msg, 1700000000) {{
    Ok(_) => return Err("plaintext http mailer with api_key was not rejected")
    Err(_) => {{}}
  }}
  const hmailer = web_mail.new_dev_http_mailer("http://{addr}/emails")
  const hid = web_mail.send_mail(hmailer, msg, 1700000000)?
  if hid != "re_12345" {{
    return Err("unexpected remote mail id: " + hid)
  }}

  // Local filesystem disk + traversal rejection
  const ldisk = web_storage.new_local_storage({local_disk:?})
  web_storage.put(ldisk, "avatars/u1.bin", b"hello-local", "application/octet-stream")?
  if !(web_storage.exists(ldisk, "avatars/u1.bin")?) {{
    return Err("local file missing")
  }}
  if web_storage.get(ldisk, "avatars/u1.bin")? != Some(b"hello-local") {{
    return Err("local content mismatch")
  }}
  match web_storage.put(ldisk, "../escape.txt", b"bad", "text/plain") {{
    Ok(_) => return Err("traversal was not rejected")
    Err(_) => {{}}
  }}
  web_storage.delete(ldisk, "avatars/u1.bin")?
  if web_storage.exists(ldisk, "avatars/u1.bin")? {{
    return Err("local file not deleted")
  }}

  // S3 SigV4 HTTP disk
  const s3 = web_storage.new_s3_storage("http://{addr}", "mybucket", "us-east-1", "AKIAKEY", "SECRETKEY")
  web_storage.put(s3, "reports/q4.txt", b"quarterly-data", "text/plain")?
  if web_storage.get(s3, "reports/q4.txt")? != Some(b"quarterly-data") {{
    return Err("s3 content mismatch")
  }}
  if !(web_storage.exists(s3, "reports/q4.txt")?) {{
    return Err("s3 head failed")
  }}
  web_storage.delete(s3, "reports/q4.txt")?

  print("MAIL_STORAGE_OK")
  return Ok(())
}}
"#,
        outbox = outbox_dir.to_str().unwrap(),
        local_disk = local_disk_dir.to_str().unwrap(),
        addr = addr
    );
    std::fs::write(dir.join("main.rift"), main_src).unwrap();

    let stdout = run_rift_project(&dir);
    common::bounded("join mock mail/s3 server", || server.join().unwrap());
    assert!(stdout.contains("MAIL_STORAGE_OK"), "{stdout}");

    let reqs = requests.lock().unwrap();
    assert_eq!(reqs.len(), 5);
    assert!(
        !reqs[0].to_ascii_lowercase().contains("authorization:"),
        "dev plaintext mail POST must not include Authorization header:\n{}",
        reqs[0]
    );
    for (i, r) in reqs.iter().enumerate().skip(1) {
        assert!(
            r.contains("AWS4-HMAC-SHA256 Credential=AKIAKEY/"),
            "missing AWS SigV4 header on S3 request {i}:\n{r}"
        );
        assert!(
            r.to_ascii_lowercase().contains("x-amz-content-sha256:"),
            "missing x-amz-content-sha256 on S3 request {i}:\n{r}"
        );
    }
}
