use serde::{Deserialize, Serialize};
use std::io::{self, BufRead};
use std::path::PathBuf;

pub const VERSION: u32 = 1;
pub const MAX_REQUEST: usize = 256 * 1024;
pub const MAX_REPLY: usize = 8 * 1024 * 1024;
pub const MAX_HITS: usize = 1000;
pub const MAX_TILES: usize = 40;

#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Query {
    pub text: String,
    pub names: bool,
    pub kind: Option<String>,
    pub folder: Option<PathBuf>,
    pub from: Option<i64>,
    pub to: Option<i64>,
    pub count: usize,
    pub like: Option<PathBuf>,
    pub each: bool,
    pub all: bool,
}

#[derive(Serialize, Deserialize)]
pub struct Request {
    pub v: u32,
    pub key: String,
    #[serde(flatten)]
    pub action: Action,
}

#[derive(Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum Action {
    Status,
    Search(Query),
    Sheet { items: Vec<SheetItem> },
}

#[derive(Serialize, Deserialize)]
pub struct SheetItem {
    pub path: PathBuf,
    pub ms: Option<u64>,
    pub page: Option<u64>,
}

impl From<&Hit> for SheetItem {
    fn from(hit: &Hit) -> Self {
        Self {
            path: PathBuf::from(&hit.path),
            ms: hit.ms,
            page: hit.page,
        }
    }
}

#[derive(Serialize, Deserialize)]
pub struct Endpoint {
    pub v: u32,
    pub port: u16,
    pub key: String,
    pub pid: u32,
}

#[derive(Default, Serialize, Deserialize)]
pub struct Hit {
    pub path: String,
    pub kind: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub at: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ms: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub page: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub copies: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub size: Option<u64>,
}

#[derive(Default, Serialize, Deserialize)]
pub struct Results {
    pub hits: Vec<Hit>,
    pub found: usize,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub guesses: bool,
    pub notes: Vec<String>,
}

pub fn line(input: impl BufRead, limit: usize) -> io::Result<Vec<u8>> {
    let mut bytes = Vec::new();
    input.take(limit as u64 + 1).read_until(b'\n', &mut bytes)?;
    if bytes.len() > limit || bytes.pop() != Some(b'\n') {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "Invalid JSON line",
        ));
    }
    Ok(bytes)
}

pub const PROGRAM_FOLDERS: &[&str] = &[
    "appdata",
    "node_modules",
    "site-packages",
    "$recycle.bin",
    "windows",
    "program files",
    "program files (x86)",
    "programdata",
    "__pycache__",
    "scoop",
];

pub fn program_path(path: &str, folder: Option<&std::path::Path>, is_dir: bool) -> bool {
    let path = path.replace('/', "\\").to_lowercase();
    let inside = folder.map(|p| p.to_string_lossy().replace('/', "\\").to_lowercase());
    let mut parts = path
        .split('\\')
        .filter(|p| !p.is_empty())
        .collect::<Vec<_>>();
    if !is_dir {
        parts.pop();
    }
    parts.into_iter().any(|part| {
        let program = part.starts_with('.') || PROGRAM_FOLDERS.contains(&part);
        program
            && !inside
                .as_ref()
                .is_some_and(|p| p.split('\\').any(|piece| piece == part))
    })
}

pub fn clock(ms: u64) -> String {
    let seconds = ms / 1000;
    if seconds >= 3600 {
        format!(
            "{}:{:02}:{:02}",
            seconds / 3600,
            seconds / 60 % 60,
            seconds % 60
        )
    } else {
        format!("{}:{:02}", seconds / 60, seconds % 60)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn framing_and_json_contract() {
        assert_eq!(line(&b"{}\n"[..], 3).unwrap(), b"{}");
        assert!(line(&b"{}\n"[..], 2).is_err());
        assert!(line(&b"{}"[..], 10).is_err());
        let hit = Hit {
            path: "file.pdf".into(),
            kind: "doc".into(),
            page: Some(2),
            ..Hit::default()
        };
        let results = Results {
            hits: vec![hit],
            found: 1,
            ..Results::default()
        };
        let mut value = serde_json::to_value(results).unwrap();
        value["v"] = VERSION.into();
        assert_eq!(
            value,
            serde_json::json!({"v":1,"hits":[{"path":"file.pdf","kind":"doc","page":2}],"found":1,"notes":[]})
        );
    }
}
