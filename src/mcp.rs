//! An MCP server over stdio (JSON-RPC 2.0, one message per line). It answers the MCP
//! protocol itself and sends tool calls to the project's daemon, starting the daemon
//! when none is running.

use std::io::{BufRead, Write};
use std::path::{Path, PathBuf};

use crate::daemon::Client;
use crate::json::{self, Json};
use crate::tools;

const PROTOCOL_VERSIONS: [&str; 3] = ["2025-06-18", "2025-03-26", "2024-11-05"];

const INSTRUCTIONS: &str = "Rift is a programming language for AI agents. The guide below describes the whole language. Read definitions with rift_read or rift_context. Pass the revisions you read to rift_edit. Use dry_run to see the errors a change causes before you commit it.";

/// The server's instructions: the usage notes, then the whole guide. Clients put
/// instructions in the system prompt, where the guide is the same for every session
/// of this version and so can be prompt-cached, instead of arriving later as a tool
/// result.
fn instructions() -> String {
    format!("{INSTRUCTIONS}\n\n{}", crate::GUIDE)
}

struct Session {
    root: PathBuf,
    client_name: String,
    daemon: Option<Client>,
}

impl Session {
    /// Sends a tool call to the daemon. Reconnects once if the connection broke.
    fn call_tool(&mut self, name: &str, args: &Json) -> Result<Json, String> {
        for attempt in 0..2 {
            if self.daemon.is_none() {
                self.daemon = Some(Client::connect(&self.root, true)?);
            }
            let client = self.daemon.as_mut().expect("connected above");
            match client.call(name, args, &self.client_name) {
                Ok(result) => return result,
                // The daemon may have stopped after an idle period; start it again.
                Err(_) if attempt == 0 => self.daemon = None,
                Err(e) => return Err(e),
            }
        }
        Err("cannot reach the daemon".into())
    }
}

fn response(id: Json, result: Result<Json, (i64, String)>) -> Json {
    let mut fields = vec![
        ("jsonrpc".to_string(), Json::Str("2.0".into())),
        ("id".to_string(), id),
    ];
    match result {
        Ok(r) => fields.push(("result".into(), r)),
        Err((code, message)) => fields.push((
            "error".into(),
            Json::Object(vec![
                ("code".into(), Json::Num(code.to_string())),
                ("message".into(), Json::Str(message)),
            ]),
        )),
    }
    Json::Object(fields)
}

fn tool_result(result: Result<Json, String>) -> Json {
    let (text, is_error) = match result {
        Ok(Json::Str(s)) => (s, false),
        Ok(j) => (j.to_string(), false),
        Err(e) => (e, true),
    };
    Json::Object(vec![
        (
            "content".into(),
            Json::Array(vec![Json::Object(vec![
                ("type".into(), Json::Str("text".into())),
                ("text".into(), Json::Str(text)),
            ])]),
        ),
        ("isError".into(), Json::Bool(is_error)),
    ])
}

fn handle(session: &mut Session, msg: &Json) -> Option<Json> {
    // A message without an id is a notification and gets no answer.
    let id = msg.get("id")?.clone();
    let method = match msg.get("method") {
        Some(Json::Str(m)) => m.as_str(),
        _ => {
            return Some(response(
                id,
                Err((-32600, "the request has no method".into())),
            ));
        }
    };
    let params = msg
        .get("params")
        .cloned()
        .unwrap_or(Json::Object(Vec::new()));
    let result = match method {
        "initialize" => {
            if let Some(Json::Str(name)) = params.get("clientInfo").and_then(|c| c.get("name")) {
                session.client_name = name.clone();
            }
            let asked = match params.get("protocolVersion") {
                Some(Json::Str(v)) => v.as_str(),
                _ => PROTOCOL_VERSIONS[0],
            };
            let version = PROTOCOL_VERSIONS
                .iter()
                .find(|v| **v == asked)
                .unwrap_or(&PROTOCOL_VERSIONS[0]);
            Ok(Json::Object(vec![
                ("protocolVersion".into(), Json::Str((*version).into())),
                (
                    "capabilities".into(),
                    Json::Object(vec![(
                        "tools".into(),
                        Json::Object(vec![("listChanged".into(), Json::Bool(false))]),
                    )]),
                ),
                (
                    "serverInfo".into(),
                    Json::Object(vec![
                        ("name".into(), Json::Str("rift".into())),
                        ("version".into(), Json::Str(crate::VERSION.into())),
                    ]),
                ),
                ("instructions".into(), Json::Str(instructions())),
            ]))
        }
        "ping" => Ok(Json::Object(Vec::new())),
        "tools/list" => Ok(Json::Object(vec![("tools".into(), tools::definitions())])),
        "tools/call" => match params.get("name") {
            Some(Json::Str(name)) => {
                let args = params
                    .get("arguments")
                    .cloned()
                    .unwrap_or(Json::Object(Vec::new()));
                let name = name.clone();
                Ok(tool_result(session.call_tool(&name, &args)))
            }
            _ => Err((-32602, "tools/call needs a tool name".into())),
        },
        other => Err((-32601, format!("method `{other}` is not supported"))),
    };
    Some(response(id, result))
}

/// Serves MCP on stdin and stdout for the project at `root`.
pub fn serve_stdio(root: &Path) -> Result<(), String> {
    let root = root
        .canonicalize()
        .map_err(|e| format!("cannot open {}: {e}", root.display()))?;
    let mut session = Session {
        root,
        client_name: "unknown".into(),
        daemon: None,
    };
    let stdin = std::io::stdin();
    let mut stdout = std::io::stdout().lock();
    for line in stdin.lock().lines() {
        let line = line.map_err(|e| e.to_string())?;
        if line.trim().is_empty() {
            continue;
        }
        let reply = match json::parse(&line) {
            Ok(msg) => handle(&mut session, &msg),
            Err(e) => Some(response(
                Json::Null,
                Err((-32700, format!("parse error: {e}"))),
            )),
        };
        if let Some(r) = reply {
            writeln!(stdout, "{r}").map_err(|e| e.to_string())?;
            stdout.flush().map_err(|e| e.to_string())?;
        }
    }
    Ok(())
}
