//! The record of a project's locked laws, `.rift/laws.json`.
//!
//! `rift policy init` and `rift policy lock` write it, from the laws as the owner has them.
//! A locked law that reads otherwise later was changed outside `rift_edit`, whose own check
//! compares a project only with itself before the edit. The record also shows that the
//! project had a policy, so a `policy.json` that was removed is noticed.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use crate::crypto::{hex_of_digest, own};
use crate::format;
use crate::json::{self, Json};
use crate::store::Workspace;

pub const FILE: &str = "laws.json";

/// What a check of the policy reports for `lock_laws` without a record.
pub const NO_RECORD: &str = "`lock_laws` is on, but the project has no .rift/laws.json to compare its laws with; the owner runs `rift policy lock` (`lock_laws`)";

/// The hash of each law's formatted text, by `module.name`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct LawLock(BTreeMap<String, String>);

fn hash(text: &str) -> String {
    hex_of_digest(&own::sha256(format::format_def(text).trim().as_bytes()))
}

impl LawLock {
    /// The laws of `ws`.
    pub fn of(ws: &Workspace) -> LawLock {
        LawLock(
            (crate::project::law_snapshots(ws).into_iter())
                .map(|((_, name), text)| (name, hash(&text)))
                .collect(),
        )
    }

    pub fn len(&self) -> usize {
        self.0.len()
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    pub fn parse(text: &str) -> Result<LawLock, String> {
        let bad = |why: &str| format!("invalid .rift/{FILE}: {why}");
        let Json::Object(fields) = json::parse(text).map_err(|e| bad(&e.to_string()))? else {
            return Err(bad("expected a JSON object"));
        };
        let mut laws = BTreeMap::new();
        for (name, value) in fields {
            let Json::Str(hash) = value else {
                return Err(bad(&format!("`{name}` must be a hash")));
            };
            if laws.insert(name.clone(), hash).is_some() {
                return Err(bad(&format!("`{name}` is there twice")));
            }
        }
        Ok(LawLock(laws))
    }

    /// Reads the record of the project at `dir`, or `None` when it has none.
    pub fn load(dir: &Path) -> Result<Option<LawLock>, String> {
        let path = dir.join(".rift").join(FILE);
        match std::fs::read_to_string(&path) {
            Ok(text) => LawLock::parse(&text).map(Some),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(format!("cannot read `{}`: {e}", path.display())),
        }
    }

    /// Writes the record of the project at `dir`.
    pub fn save(&self, dir: &Path) -> Result<PathBuf, String> {
        let rift_dir = dir.join(".rift");
        std::fs::create_dir_all(&rift_dir)
            .map_err(|e| format!("cannot create `{}`: {e}", rift_dir.display()))?;
        let path = rift_dir.join(FILE);
        let mut text = String::from("{");
        for (i, (name, hash)) in self.0.iter().enumerate() {
            text.push_str(if i == 0 { "\n  " } else { ",\n  " });
            text.push_str(&format!(
                "{}: {}",
                Json::Str(name.clone()),
                Json::Str(hash.clone())
            ));
        }
        text.push_str(if self.0.is_empty() { "}\n" } else { "\n}\n" });
        std::fs::write(&path, text)
            .map_err(|e| format!("cannot write `{}`: {e}", path.display()))?;
        Ok(path)
    }

    /// The first law of the record that `ws` does not have as it was recorded. Every law
    /// of a name is compared, so a second law of that name does not hide a change.
    pub fn violation(&self, ws: &Workspace) -> Option<String> {
        let mut now: BTreeMap<String, Vec<String>> = BTreeMap::new();
        for ((_, name), text) in crate::project::law_snapshots(ws) {
            now.entry(name).or_default().push(hash(&text));
        }
        self.0.iter().find_map(|(name, recorded)| {
            let what = match now.get(name) {
                None => "is missing",
                Some(found) if found.iter().any(|h| h != recorded) => "was changed",
                Some(_) => return None,
            };
            Some(format!(
                "locked law `{name}` {what} since it was recorded in .rift/{FILE}; the owner runs `rift policy lock` to accept that"
            ))
        })
    }
}
