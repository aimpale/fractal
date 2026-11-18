//! Tiny line-based store for the demo home (no serde, no registry, no user data).
use std::{collections::BTreeMap, fs, path::PathBuf};

pub struct Store { pub path: PathBuf }

fn esc(s: &str) -> String { s.replace('\\', "\\\\").replace('|', "\\p").replace('\n', "\\n") }
fn unesc(s: &str) -> String {
    let mut out = String::new(); let mut it = s.chars();
    while let Some(c) = it.next() {
        if c == '\\' { match it.next() { Some('p') => out.push('|'), Some('n') => out.push('\n'), Some(x) => out.push(x), None => {} } } else { out.push(c) }
    }
    out
}

#[derive(Default, Clone)]
pub struct Saved {
    pub kv: BTreeMap<String, String>,
    pub lists: BTreeMap<String, Vec<Vec<String>>>,
}

impl Store {
    pub fn load(&self) -> Saved {
        let mut s = Saved::default();
        if let Ok(text) = fs::read_to_string(&self.path) {
            for line in text.lines() {
                if let Some(rest) = line.strip_prefix("L ") {
                    let mut parts = rest.split('|').map(unesc);
                    if let Some(name) = parts.next() { s.lists.entry(name).or_default().push(parts.collect()); }
                } else if let Some((k, v)) = line.split_once('=') { s.kv.insert(k.to_string(), unesc(v)); }
            }
        }
        s
    }
    pub fn save(&self, s: &Saved) -> std::io::Result<()> {
        if let Some(dir) = self.path.parent() { fs::create_dir_all(dir)?; }
        let mut out = String::from("# Fractal Moon Silver static — demo home. Safe to delete.\n");
        for (k, v) in &s.kv { out.push_str(&format!("{}={}\n", k, esc(v))); }
        for (name, rows) in &s.lists { for r in rows {
            out.push_str("L "); out.push_str(&esc(name));
            for f in r { out.push('|'); out.push_str(&esc(f)); }
            out.push('\n');
        } }
        let tmp = self.path.with_extension("tmp");
        fs::write(&tmp, out)?; fs::rename(&tmp, &self.path)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test] fn roundtrip() {
        let dir = std::env::temp_dir().join(format!("fms-store-{}", std::process::id()));
        let st = Store { path: dir.join("s.txt") };
        let mut s = Saved::default();
        s.kv.insert("theme".into(), "dark|x\ny".into());
        s.lists.entry("collection".into()).or_default().push(vec!["t1".into(), "a|b".into()]);
        st.save(&s).unwrap();
        let l = st.load();
        assert_eq!(l.kv["theme"], "dark|x\ny");
        assert_eq!(l.lists["collection"][0], vec!["t1".to_string(), "a|b".to_string()]);
        let _ = fs::remove_dir_all(dir);
    }
}
