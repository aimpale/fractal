//! Explicit root/policy authority and the built-in read boundary.
//!
//! A policy only narrows the built-in deny boundary. It cannot grant access to
//! `.codex`, archives/media, data homes, keys, or build output.

use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

use crate::model::{sha256_hex, POLICY_SCHEMA};

/// Directory names never entered. Matching is case-insensitive on Windows.
pub const DENY_DIR_NAMES: &[&str] = &[
    ".git",
    ".hg",
    ".svn",
    ".codex",
    ".codex-arch",
    ".ssh",
    ".aws",
    ".gnupg",
    ".config",
    "private",
    "auth",
    "secrets",
    "media",
    "archives",
    "archive",
    "target",
    "node_modules",
    "__pycache__",
    ".venv",
    "venv",
    "env",
    ".next",
    ".gradle",
    "dist",
    "build",
    "out",
    "bin",
    "obj",
    "coverage",
    ".pytest_cache",
    ".mypy_cache",
    ".ruff_cache",
    ".cache",
];

pub const DENY_FILE_NAMES: &[&str] = &[
    ".env",
    ".netrc",
    ".npmrc",
    "credentials",
    "credentials.json",
    "credentials.toml",
    "auth.json",
    "id_rsa",
    "id_ed25519",
    "id_ecdsa",
];

pub const DENY_FILE_SUFFIXES: &[&str] = &[
    ".key",
    ".pem",
    ".pfx",
    ".p12",
    ".kdbx",
    ".secret",
    ".db",
    ".db-wal",
    ".db-shm",
    ".sqlite",
    ".sqlite3",
    ".sql",
];

#[derive(Clone, Debug, Serialize, Deserialize)]
struct PolicyFile {
    #[serde(default)]
    schema: Option<String>,
    #[serde(default)]
    allowed_roots: Vec<String>,
    #[serde(default)]
    deny_globs: Vec<String>,
}

#[derive(Clone, Debug)]
pub struct Policy {
    pub schema: String,
    pub source: String,
    pub allowed_roots: Vec<PathBuf>,
    pub deny_globs: Vec<String>,
    pub hash: String,
    pub explicit: bool,
}

impl Policy {
    /// Default authority: the explicitly selected root is the only allowed root.
    pub fn for_root(root: &Path) -> Self {
        let mut p = Self {
            schema: POLICY_SCHEMA.to_string(),
            source: "explicit --root".to_string(),
            allowed_roots: vec![root.to_path_buf()],
            deny_globs: Vec::new(),
            hash: String::new(),
            explicit: false,
        };
        p.hash = p.compute_hash();
        p
    }

    pub fn from_file(path: &Path, root: &Path) -> Result<Self, String> {
        if protected_namespace(path) { return Err("policy path is in a protected namespace".into()); }
        let bytes = crate::scan::read_control_file(path, 1_048_576)
            .map_err(|e| format!("cannot read policy: {e}"))?;
        if bytes.len() > 1_048_576 {
            return Err("policy file exceeds 1 MiB".to_string());
        }
        let text = String::from_utf8_lossy(&bytes);
        let text = text.trim_start_matches('\u{feff}');
        let file: PolicyFile = serde_json::from_str(text)
            .map_err(|e| format!("invalid policy JSON: {e}"))?;
        if let Some(schema) = &file.schema
            && schema != POLICY_SCHEMA
        {
            return Err(format!(
                "policy schema {schema:?} is not {POLICY_SCHEMA:?}"
            ));
        }
        if file.allowed_roots.is_empty() {
            return Err("policy must declare at least one allowed_root".to_string());
        }
        let base = path.parent().unwrap_or_else(|| Path::new("."));
        let mut allowed = Vec::new();
        for raw in &file.allowed_roots {
            let candidate = Path::new(raw);
            let joined = if candidate.is_absolute() {
                candidate.to_path_buf()
            } else {
                base.join(candidate)
            };
            let canonical = crate::scan::canonical_plain(&joined)
                .map_err(|e| format!("allowed_root {} is not accessible: {e}", joined.display()))?;
            allowed.push(canonical);
        }
        allowed.sort_by_key(|p| crate::scan::path_key(p));
        allowed.dedup_by(|a, b| crate::scan::path_key(a) == crate::scan::path_key(b));
        let mut p = Self {
            schema: POLICY_SCHEMA.to_string(),
            source: path.to_string_lossy().to_string(),
            allowed_roots: allowed,
            deny_globs: file.deny_globs,
            hash: String::new(),
            explicit: true,
        };
        p.hash = p.compute_hash();
        // Validate after allowed roots are known; the caller repeats the check
        // before any enumeration and this early check only reports a clear error.
        p.check_root_quiet(root)?;
        Ok(p)
    }

    fn compute_hash(&self) -> String {
        let mut lines = Vec::new();
        lines.push(format!("schema={}", self.schema));
        lines.push("builtin_deny=1".to_string());
        let mut roots: Vec<String> = self
            .allowed_roots
            .iter()
            .map(|p| crate::scan::path_key(p))
            .collect();
        roots.sort();
        for r in roots {
            lines.push(format!("allowed_root={r}"));
        }
        let mut globs = self.deny_globs.clone();
        globs.sort();
        for g in globs {
            lines.push(format!("deny_glob={g}"));
        }
        sha256_hex(lines.join("\n").as_bytes())
    }

    pub fn check_root_quiet(&self, root: &Path) -> Result<(), String> {
        if protected_namespace(root) || root.components().any(|part|
            is_denied_dir_name(&part.as_os_str().to_string_lossy())) {
            return Err("selected root is in a built-in denied source namespace".into());
        }
        let key = crate::scan::path_key(root);
        let allowed = self.allowed_roots.iter().any(|a| {
            let ak = crate::scan::path_key(a);
            key == ak || key.starts_with(&format!("{ak}/"))
        });
        if allowed {
            Ok(())
        } else {
            Err("selected root is outside the explicit allowed_roots policy".to_string())
        }
    }

    pub fn check_root(&self, root: &Path) -> Result<(), String> {
        self.check_root_quiet(root).map_err(|_| {
            "DENIED: selected root is outside the explicit allowed_roots policy".to_string()
        })
    }

    pub fn is_denied_path(&self, rel: &str, is_dir: bool) -> bool {
        let rel = rel.trim_matches('/');
        let name = rel.rsplit('/').next().unwrap_or(rel);
        if is_dir {
            if is_denied_dir_name(name) {
                return true;
            }
        } else {
            if is_denied_file_name(name) {
                return true;
            }
        }
        self.deny_globs
            .iter()
            .any(|g| glob_match(g, rel, is_dir))
    }
}

pub(crate) fn protected_namespace(path: &Path) -> bool {
    path.components().any(|part| matches!(part.as_os_str().to_string_lossy().to_ascii_lowercase().as_str(),
        ".git" | ".hg" | ".svn" | ".codex" | ".codex-arch" | ".grok" | ".config"
        | ".ssh" | ".aws" | ".gnupg" | "private" | "auth" | "secrets" | "fractal-data"))
}

pub fn is_denied_dir_name(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    DENY_DIR_NAMES.iter().any(|d| lower == *d)
        || lower.ends_with("-data")
        || lower.ends_with("-runtime")
        || lower == "fractal-data"
}

pub fn is_denied_file_name(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    if DENY_FILE_NAMES.iter().any(|d| lower == *d) {
        return true;
    }
    if lower.starts_with(".env.") {
        return true;
    }
    DENY_FILE_SUFFIXES.iter().any(|s| lower.ends_with(s))
}

/// Determine a path that ends at a denied component. Used by the scanner so a
/// denied directory is not descended into even if a symlink was missed.
pub fn denied_component(rel: &str, is_dir: bool) -> bool {
    let components: Vec<&str> = rel.split('/').filter(|c| !c.is_empty()).collect();
    for (i, name) in components.iter().enumerate() {
        let last = i + 1 == components.len();
        if last && !is_dir {
            if is_denied_file_name(name) {
                return true;
            }
        } else if is_denied_dir_name(name) {
            return true;
        }
    }
    false
}

/// Small glob matcher for policy/ignore patterns.
/// `**` crosses `/`, `*` and `?` do not. If the pattern has no `/`, it is
/// matched against the basename; otherwise from the start of `text`.
pub fn glob_match(pattern: &str, text: &str, is_dir: bool) -> bool {
    let mut pat = pattern.trim().replace('\\', "/");
    if pat.is_empty() {
        return false;
    }
    if pat.ends_with('/') {
        if !is_dir {
            return false;
        }
        pat.pop();
    }
    let text = text.trim_start_matches('/');
    let pat = pat.trim_start_matches('/');
    let (p, t) = if cfg!(windows) {
        (pat.to_lowercase(), text.to_lowercase())
    } else {
        (pat.to_string(), text.to_string())
    };
    if !p.contains('/') {
        t.split('/').any(|component| wildcard(&p, component))
    } else {
        wildcard(&p, &t)
    }
}

fn wildcard(p: &str, t: &str) -> bool {
    let p: Vec<char> = p.chars().collect();
    let t: Vec<char> = t.chars().collect();
    let mut memo = vec![vec![None; t.len() + 1]; p.len() + 1];
    fn go(
        p: &[char],
        t: &[char],
        i: usize,
        j: usize,
        memo: &mut [Vec<Option<bool>>],
    ) -> bool {
        if let Some(v) = memo[i][j] {
            return v;
        }
        let ans = if i == p.len() {
            j == t.len()
        } else if p[i] == '*' {
            let double = i + 1 < p.len() && p[i + 1] == '*';
            if double {
                let mut k = j;
                let mut ok = go(p, t, i + 2, j, memo);
                while !ok && k < t.len() {
                    k += 1;
                    ok = go(p, t, i + 2, k, memo);
                }
                ok
            } else {
                let mut k = j;
                let mut ok = go(p, t, i + 1, j, memo);
                while !ok && k < t.len() && t[k] != '/' {
                    k += 1;
                    ok = go(p, t, i + 1, k, memo);
                }
                ok
            }
        } else if p[i] == '?' {
            j < t.len() && t[j] != '/' && go(p, t, i + 1, j + 1, memo)
        } else {
            j < t.len() && p[i] == t[j] && go(p, t, i + 1, j + 1, memo)
        };
        memo[i][j] = Some(ans);
        ans
    }
    go(&p, &t, 0, 0, &mut memo)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn deny_names_cover_private_and_generated_inputs() {
        assert!(is_denied_dir_name("private"));
        assert!(is_denied_dir_name(".codex"));
        assert!(is_denied_dir_name("Fractal-data"));
        assert!(is_denied_dir_name("some-runtime"));
        assert!(!is_denied_dir_name("src"));
        assert!(is_denied_file_name(".env"));
        assert!(is_denied_file_name("server.pem"));
        assert!(is_denied_file_name("store.db"));
        assert!(!is_denied_file_name("Cargo.toml"));
    }

    #[test]
    fn globs_handles_star_double_star_and_basename() {
        assert!(glob_match("**/private/**", "a/private/b.rs", false));
        assert!(glob_match("*.key", "a/b.key", false));
        assert!(!glob_match("*.key", "a/b.pem", false));
        assert!(glob_match("graph/tests/fixtures/**", "graph/tests/fixtures/x/y.rs", false));
        assert!(glob_match("target", "target", false));
        assert!(glob_match("target", "target", true));
    }

    #[test]
    fn denied_components_fail_closed() {
        assert!(denied_component("a/private/b.rs", false));
        assert!(denied_component("a/keys/x.pem", false));
        assert!(!denied_component("a/src/lib.rs", false));
    }
}
