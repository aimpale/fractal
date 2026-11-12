//! Cross-file resolution over one declared snapshot.
//!
//! Facts are produced per file and keyed by the snapshot's raw bytes. All
//! inter-file work (crate/module attribution, aliases, re-exports, calls,
//! packages, docs, Slint naming, unknown accounting) happens here, never inside
//! a byte-only fact cache.

use std::collections::{BTreeMap, BTreeSet};

use crate::model::{
    CheckView, ContractView, DocCommandFact, DocLinkFact, DocMentionFact, EdgeTarget, EdgeView,
    FileFacts, FileKind, ImportFact, Loc, PackageFact, ParseState, RegistryRowFact, SnapshotData,
    SymbolFact, TargetView, UnknownView,
};
use crate::scan::rel_key;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Resolved {
    Symbol(String),
    Module(String),
    External(String),
    Unknown,
}

#[derive(Clone, Debug)]
struct FileInfo {
    rel: String,
    crate_name: String,
    module: String,
    package: Option<String>,
    parse: ParseState,
}

#[derive(Clone, Debug)]
#[allow(dead_code)]
struct SymbolRef {
    fqn: String,
    fact: SymbolFact,
    file: String,
    module: String,
    crate_name: String,
}

#[derive(Clone, Debug)]
struct ImportRef {
    fact: ImportFact,
    target: Resolved,
    binding: String,
    conditional: bool,
    via: Vec<String>,
}

#[derive(Clone, Debug)]
#[allow(dead_code)]
struct Reexport {
    key: String,
    target: Resolved,
    conditional: bool,
    via: Vec<String>,
    file: String,
    line: u32,
    cfg: Option<String>,
}

#[derive(Clone, Debug)]
#[allow(dead_code)]
struct CallResolution {
    target: Resolved,
    conditional: bool,
    via: Vec<String>,
    reason: Option<String>,
    method_not_edge: bool,
}

#[derive(Clone, Debug, Default)]
struct ModuleBindings {
    map: BTreeMap<String, Vec<Resolved>>,
    conditional: BTreeSet<String>,
}

pub struct Project<'a> {
    data: &'a SnapshotData,
    files: BTreeMap<String, &'a FileFacts>,
    infos: BTreeMap<String, FileInfo>,
    packages_by_name: BTreeMap<String, &'a PackageFact>,
    package_by_manifest: BTreeMap<String, &'a PackageFact>,
    symbols: BTreeMap<String, SymbolRef>,
    symbols_by_name: BTreeMap<String, Vec<String>>,
    symbols_by_file: BTreeMap<String, Vec<String>>,
    modules: BTreeMap<String, String>,
    local_modules: BTreeMap<String, BTreeMap<String, String>>,
    imports: BTreeMap<String, Vec<ImportRef>>,
    reexports: BTreeMap<String, Reexport>,
    glob_reexports: Vec<(String, String)>,
    module_bindings: BTreeMap<String, ModuleBindings>,
    crate_names: BTreeSet<String>,
}

impl<'a> Project<'a> {
    pub fn new(data: &'a SnapshotData) -> Self {
        let mut files = BTreeMap::new();
        for f in &data.facts {
            files.entry(rel_key(&f.rel)).or_insert(f);
        }
        let mut packages_by_name = BTreeMap::new();
        let mut package_by_manifest = BTreeMap::new();
        for p in &data.packages {
            packages_by_name.insert(normalize_crate(&p.name), p);
            package_by_manifest.insert(rel_key(&p.manifest), p);
        }
        let mut project = Self {
            data,
            files,
            infos: BTreeMap::new(),
            packages_by_name,
            package_by_manifest,
            symbols: BTreeMap::new(),
            symbols_by_name: BTreeMap::new(),
            symbols_by_file: BTreeMap::new(),
            modules: BTreeMap::new(),
            local_modules: BTreeMap::new(),
            imports: BTreeMap::new(),
            reexports: BTreeMap::new(),
            glob_reexports: Vec::new(),
            module_bindings: BTreeMap::new(),
            crate_names: BTreeSet::new(),
        };
        project.assign_modules();
        project.build_symbols();
        project.build_local_modules();
        project.build_imports();
        project.build_reexports();
        // Re-resolve imports now that re-export aliases exist; then refresh the
        // re-export table for chains that needed the aliases.
        project.build_imports();
        project.build_reexports();
        project.build_module_bindings();
        project
    }

    fn assign_modules(&mut self) {
        let mut dirs: Vec<(String, &'a PackageFact)> = Vec::new();
        for p in &self.data.packages {
            let dir = p
                .root_dir
                .clone()
                .unwrap_or_else(|| {
                    p.manifest
                        .rsplit_once('/')
                        .map(|(d, _)| d.to_string())
                        .unwrap_or_default()
                })
                .trim_matches('/')
                .to_string();
            dirs.push((dir, p));
        }
        // Crate roots and package ownership for every Rust file.
        let mut file_infos: BTreeMap<String, FileInfo> = BTreeMap::new();
        for (_, f) in &self.files {
            if f.kind != FileKind::Rust {
                continue;
            }
            let rel = f.rel.replace('\\', "/");
            let mut best: Option<(&PackageFact, String, String)> = None;
            for (dir, pkg) in &dirs {
                let prefix = if dir.is_empty() {
                    String::new()
                } else {
                    format!("{dir}/")
                };
                if !prefix.is_empty() && !rel.starts_with(&prefix) {
                    continue;
                }
                let sub = &rel[prefix.len()..];
                if sub.starts_with("src/") || sub == "build.rs" || sub.starts_with("tests/")
                    || sub.starts_with("examples/") || sub.starts_with("benches/")
                {
                    best = Some((pkg, dir.clone(), sub.to_string()));
                    break;
                }
            }
            let Some((pkg, dir, sub)) = best else {
                continue;
            };
            let pkg_crate = normalize_crate(&pkg.name);
            let lib_crate = pkg
                .lib_name
                .as_deref()
                .map(normalize_crate)
                .unwrap_or_else(|| pkg_crate.clone());
            let bin_crate = pkg
                .bin_name
                .as_deref()
                .map(normalize_crate)
                .unwrap_or_else(|| pkg_crate.clone());
            let (crate_name, module) = if sub == "build.rs" {
                (format!("{pkg_crate}_build"), "build".to_string())
            } else if let Some(rest) = sub.strip_prefix("src/bin/") {
                let stem = rest.trim_end_matches(".rs").replace('/', "_");
                (normalize_crate(&stem), String::new())
            } else if sub == "src/main.rs" {
                (bin_crate.clone(), String::new())
            } else if sub == "src/lib.rs" {
                (lib_crate.clone(), String::new())
            } else if let Some(rest) = sub.strip_prefix("src/") {
                let module = module_from_src(rest);
                let has_lib = self.has_file(&join_dir(&dir, "src/lib.rs"));
                let crate_name = if has_lib { lib_crate } else { bin_crate };
                (crate_name, module)
            } else if let Some(rest) = sub.strip_prefix("tests/") {
                let stem = rest.trim_end_matches(".rs").replace('/', "_");
                (normalize_crate(&stem), String::new())
            } else if sub.starts_with("examples/") || sub.starts_with("benches/") {
                let stem = sub
                    .rsplit('/')
                    .next()
                    .unwrap_or("example")
                    .trim_end_matches(".rs");
                (normalize_crate(stem), String::new())
            } else {
                (pkg_crate, String::new())
            };
            let full_module = if module.is_empty() {
                crate_name.clone()
            } else {
                format!("{crate_name}::{module}")
            };
            file_infos.insert(
                rel_key(&rel),
                FileInfo {
                    rel,
                    crate_name,
                    module: full_module,
                    package: Some(pkg.name.clone()),
                    parse: f.parse,
                },
            );
        }
        // Files outside a recognized package (for example a standalone fixture
        // root) still get a deterministic crate/module so their facts are usable.
        for (_, f) in &self.files {
            if f.kind != FileKind::Rust {
                continue;
            }
            let key = rel_key(&f.rel);
            if file_infos.contains_key(&key) {
                continue;
            }
            let rel = f.rel.replace('\\', "/");
            let stem = rel.trim_end_matches(".rs").replace(['/', '\\'], "_");
            let crate_name = normalize_crate(&format!("file_{stem}"));
            file_infos.insert(
                key,
                FileInfo {
                    rel,
                    crate_name: crate_name.clone(),
                    module: crate_name,
                    package: None,
                    parse: f.parse,
                },
            );
        }
        for info in file_infos.values() {
            self.crate_names.insert(info.crate_name.clone());
            self.modules
                .entry(info.module.clone())
                .or_insert_with(|| info.rel.clone());
        }
        self.infos = file_infos;
    }

    fn has_file(&self, rel: &str) -> bool {
        self.files.contains_key(&rel_key(rel))
    }

    fn build_symbols(&mut self) {
        for (key, info) in &self.infos {
            let Some(f) = self.files.get(key) else {
                continue;
            };
            for sym in &f.symbols {
                let qual = sym.qual.trim_matches(':');
                let fqn = if qual.is_empty() {
                    info.module.clone()
                } else {
                    format!("{}::{}", info.module, qual)
                };
                let s = SymbolRef {
                    fqn: fqn.clone(),
                    fact: sym.clone(),
                    file: info.rel.clone(),
                    module: info.module.clone(),
                    crate_name: info.crate_name.clone(),
                };
                self.symbols.entry(fqn.clone()).or_insert(s);
                self.symbols_by_name
                    .entry(sym.name.clone())
                    .or_default()
                    .push(fqn.clone());
                self.symbols_by_file
                    .entry(rel_key(&info.rel))
                    .or_default()
                    .push(fqn);
            }
        }
        for list in self.symbols_by_name.values_mut() {
            list.sort();
            list.dedup();
        }
        for list in self.symbols_by_file.values_mut() {
            list.sort();
            list.dedup();
        }
    }

    fn build_local_modules(&mut self) {
        let rels: Vec<(String, String, Vec<crate::model::ModFact>)> = self
            .infos
            .iter()
            .filter_map(|(key, info)| {
                self.files
                    .get(key)
                    .map(|f| (key.clone(), info.rel.clone(), f.mods.clone()))
            })
            .collect();
        for (key, rel, mods) in rels {
            let mut map = BTreeMap::new();
            for m in &mods {
                if m.inline {
                    continue;
                }
                let target = if let Some(attr) = &m.path_attr {
                    normalize_join(&rel, attr)
                } else {
                    mod_file_candidates(&rel, &m.name)
                        .into_iter()
                        .find(|candidate| self.has_file(candidate))
                        .unwrap_or_default()
                };
                if target.is_empty() {
                    continue;
                }
                if let Some(tinfo) = self.infos.get(&rel_key(&target)) {
                    map.insert(m.name.clone(), tinfo.module.clone());
                }
            }
            self.local_modules.insert(key, map);
        }
    }

    fn build_imports(&mut self) {
        let keys: Vec<String> = self.infos.keys().cloned().collect();
        for key in keys {
            let Some(info) = self.infos.get(&key).cloned() else {
                continue;
            };
            let Some(f) = self.files.get(&key) else {
                continue;
            };
            let mut out = Vec::new();
            for imp in &f.imports {
                let (target, cond, via) = self.resolve_import(&info, imp);
                let binding = imp
                    .alias
                    .clone()
                    .unwrap_or_else(|| last_segment(&imp.path).to_string());
                out.push(ImportRef {
                    fact: imp.clone(),
                    target,
                    binding,
                    conditional: cond
                        || imp.cfg.is_some()
                        || info.parse == ParseState::Partial,
                    via,
                });
            }
            self.imports.insert(key, out);
        }
    }

    fn build_reexports(&mut self) {
        // Public imports become module bindings. Resolve iteratively so a chain
        // of re-exports converges; unresolved links stay unknown.
        self.reexports.clear();
        let mut pending: Vec<(String, String, ImportFact, Option<String>)> = Vec::new();
        for (key, imports) in &self.imports {
            let Some(info) = self.infos.get(key) else {
                continue;
            };
            for imp in imports {
                if !imp.fact.public || imp.fact.glob {
                    continue;
                }
                let binding = imp.binding.clone();
                let module = info.module.clone();
                pending.push((
                    format!("{module}::{binding}"),
                    key.clone(),
                    imp.fact.clone(),
                    imp.fact.cfg.clone(),
                ));
            }
        }
        for _ in 0..8 {
            let mut changed = false;
            for (key, origin, imp, cfg) in pending.clone() {
                if self.reexports.contains_key(&key) {
                    continue;
                }
                let Some(info) = self.infos.get(&origin) else {
                    continue;
                };
                let (resolved, conditional, via) = self.resolve_import(info, &imp);
                if !matches!(resolved, Resolved::Unknown | Resolved::External(_)) {
                    self.reexports.insert(
                        key.clone(),
                        Reexport {
                            key,
                            target: resolved,
                            conditional: conditional || imp.cfg.is_some(),
                            via,
                            file: info.rel.clone(),
                            line: imp.line,
                            cfg,
                        },
                    );
                    changed = true;
                }
            }
            if !changed {
                break;
            }
        }
        // Public glob re-exports: `pub use foo::*;` makes names visible through
        // the current module. Keep the target module; binding resolution treats
        // it as conditional.
        self.glob_reexports.clear();
        for (key, info) in &self.infos {
            let Some(imports) = self.imports.get(key) else {
                continue;
            };
            for imp in imports {
                if imp.fact.public && imp.fact.glob {
                    if let Resolved::Module(m) = &imp.target {
                        self.glob_reexports.push((info.module.clone(), m.clone()));
                    }
                }
            }
        }
    }

    fn build_module_bindings(&mut self) {
        for (fqn, sym) in &self.symbols {
            let Some((module, name)) = fqn.rsplit_once("::") else {
                continue;
            };
            self.module_bindings
                .entry(module.to_string())
                .or_default()
                .map
                .entry(name.to_string())
                .or_default()
                .push(Resolved::Symbol(fqn.clone()));
            let _ = sym;
        }
        for (key, re) in &self.reexports {
            let Some((module, binding)) = key.rsplit_once("::") else {
                continue;
            };
            self.module_bindings
                .entry(module.to_string())
                .or_default()
                .map
                .entry(binding.to_string())
                .or_default()
                .push(re.target.clone());
        }
        // Private `use` bindings are visible to child modules and to `super::*`
        // within the same crate; keeping them here lets a glob import resolve
        // the names that a child module actually sees.
        for (key, imports) in &self.imports {
            let Some(info) = self.infos.get(key) else {
                continue;
            };
            for imp in imports {
                if imp.fact.glob || imp.fact.public {
                    continue;
                }
                let entry = self
                    .module_bindings
                    .entry(info.module.clone())
                    .or_default();
                entry
                    .map
                    .entry(imp.binding.clone())
                    .or_default()
                    .push(imp.target.clone());
                if imp.conditional {
                    entry.conditional.insert(imp.binding.clone());
                }
            }
        }
        for (origin, target) in &self.glob_reexports {
            if let Some(bindings) = self.module_bindings.get(target).cloned() {
                let entry = self.module_bindings.entry(origin.clone()).or_default();
                for (name, targets) in bindings.map {
                    entry.map.entry(name.clone()).or_default().extend(targets);
                    entry.conditional.insert(name);
                }
            }
        }
    }

    // ---- path resolution -------------------------------------------------

    fn absolute_candidate(&self, info: &FileInfo, raw: &str) -> Option<String> {
        let raw = raw.trim().trim_start_matches("::");
        if raw.is_empty() {
            return None;
        }
        if raw == "crate" {
            return Some(info.crate_name.clone());
        }
        if let Some(rest) = raw.strip_prefix("crate::") {
            return Some(format!("{}::{rest}", info.crate_name));
        }
        if raw == "self" {
            return Some(info.module.clone());
        }
        if let Some(rest) = raw.strip_prefix("self::") {
            return Some(format!("{}::{rest}", info.module));
        }
        if raw == "super" {
            return Some(parent_module(&info.module));
        }
        if raw.starts_with("super::") {
            let mut module = info.module.clone();
            let mut rest = raw;
            while let Some(next) = rest.strip_prefix("super::") {
                module = parent_module(&module);
                rest = next;
            }
            return Some(if rest.is_empty() {
                module
            } else {
                format!("{module}::{rest}")
            });
        }
        let first = raw.split("::").next().unwrap_or("");
        // A local `mod host;` wins over an unrelated crate named `host` that
        // may exist elsewhere in the snapshot (for example an integration test
        // crate derived from `tests/host.rs`).
        if let Some(target) = self
            .local_modules
            .get(&rel_key(&info.rel))
            .and_then(|m| m.get(first))
        {
            let rest = raw.strip_prefix(first).unwrap_or("");
            return Some(format!("{target}{rest}"));
        }
        if self.crate_names.contains(first) {
            return Some(raw.to_string());
        }
        // Rust 2015-style local sibling or an unqualified external path. The
        // caller still has to match a known symbol/module; otherwise it is
        // unknown, not a dependency.
        Some(format!("{}::{raw}", info.module))
    }

    fn resolve_fqn(&self, candidate: &str) -> (Resolved, Vec<String>, bool) {
        let candidate = candidate.trim_matches(':');
        if let Some(sym) = self.symbols.get(candidate) {
            return (
                Resolved::Symbol(sym.fqn.clone()),
                Vec::new(),
                false,
            );
        }
        // A named re-export such as `fractal_mem::HostSession` must win over
        // the crate-root module of the same prefix.
        if let Some(re) = self.reexports.get(candidate) {
            return (re.target.clone(), re.via.clone(), re.conditional);
        }
        if let Some(_file) = self.modules.get(candidate) {
            return (Resolved::Module(candidate.to_string()), Vec::new(), false);
        }
        // An alias can be a re-export key that itself points at a symbol.
        let mut current = candidate.to_string();
        for _ in 0..8 {
            let Some(re) = self.reexports.get(&current) else {
                break;
            };
            current = match &re.target {
                Resolved::Symbol(s) => s.clone(),
                Resolved::Module(m) => m.clone(),
                _ => break,
            };
            if let Some(sym) = self.symbols.get(&current) {
                return (Resolved::Symbol(sym.fqn.clone()), re.via.clone(), re.conditional);
            }
            if self.modules.contains_key(&current) {
                return (Resolved::Module(current), re.via.clone(), re.conditional);
            }
        }
        if !candidate.contains("::") {
            return (Resolved::Unknown, Vec::new(), false);
        }
        // An external crate path is not a local dependency. Keep it explicit.
        let first = candidate.split("::").next().unwrap_or("");
        if !self.crate_names.contains(first) && !self.modules.keys().any(|m| m == first) {
            return (Resolved::External(candidate.to_string()), Vec::new(), false);
        }
        (Resolved::Unknown, Vec::new(), false)
    }

    fn resolve_import(&self, info: &FileInfo, imp: &ImportFact) -> (Resolved, bool, Vec<String>) {
        let Some(candidate) = self.absolute_candidate(info, &imp.path) else {
            return (Resolved::Unknown, false, Vec::new());
        };
        let (resolved, via, conditional) = self.resolve_fqn(&candidate);
        if matches!(resolved, Resolved::Unknown) {
            // `use model::AppState` where `model` is a local `mod` handled above;
            // try the raw path as a crate-relative fallback only if it is known.
            if let Some((res, v, c)) = self.try_binding_prefix(info, &imp.path) {
                return (res, c || conditional, v);
            }
        }
        (resolved, conditional, via)
    }

    fn try_binding_prefix(
        &self,
        info: &FileInfo,
        raw: &str,
    ) -> Option<(Resolved, Vec<String>, bool)> {
        let (first, rest) = raw.split_once("::")?;
        let key = rel_key(&info.rel);
        let imports = self.imports.get(&key)?;
        for imp in imports {
            if imp.binding != first {
                continue;
            }
            match &imp.target {
                Resolved::Module(m) => {
                    let candidate = format!("{m}::{rest}");
                    let (res, via, cond) = self.resolve_fqn(&candidate);
                    if !matches!(res, Resolved::Unknown) {
                        return Some((res, via, cond || imp.conditional));
                    }
                }
                Resolved::Symbol(fqn) => {
                    let candidate = format!("{fqn}::{rest}");
                    let (res, via, cond) = self.resolve_fqn(&candidate);
                    if !matches!(res, Resolved::Unknown) {
                        return Some((res, via, cond || imp.conditional));
                    }
                }
                _ => {}
            }
        }
        None
    }

    fn resolve_binding(&self, info: &FileInfo, name: &str) -> CallResolution {
        let key = rel_key(&info.rel);
        if let Some(imports) = self.imports.get(&key) {
            for imp in imports {
                if imp.fact.glob {
                    continue;
                }
                if imp.binding == name {
                    if let Resolved::Symbol(_) | Resolved::Module(_) = &imp.target {
                        return CallResolution {
                            target: imp.target.clone(),
                            conditional: imp.conditional,
                            via: imp.via.clone(),
                            reason: None,
                            method_not_edge: false,
                        };
                    }
                }
            }
            let mut glob_hits: Vec<(Resolved, bool, Vec<String>)> = Vec::new();
            for imp in imports {
                if !imp.fact.glob {
                    continue;
                }
                let Resolved::Module(m) = &imp.target else {
                    continue;
                };
                if let Some(bindings) = self.module_bindings.get(m) {
                    if let Some(targets) = bindings.map.get(name) {
                        let conditional =
                            imp.conditional || bindings.conditional.contains(name);
                        for t in targets {
                            glob_hits.push((t.clone(), conditional, imp.via.clone()));
                        }
                    }
                }
            }
            if glob_hits.len() == 1 {
                let (target, conditional, via) = glob_hits.remove(0);
                return CallResolution {
                    target,
                    conditional,
                    via,
                    reason: None,
                    method_not_edge: false,
                };
            }
            if glob_hits.len() > 1 {
                return CallResolution {
                    target: Resolved::Unknown,
                    conditional: true,
                    via: Vec::new(),
                    reason: Some("glob import resolves to multiple names".to_string()),
                    method_not_edge: false,
                };
            }
        }
        if let Some(bindings) = self.module_bindings.get(&info.module) {
            if let Some(targets) = bindings.map.get(name) {
                if targets.len() == 1 {
                    return CallResolution {
                        target: targets[0].clone(),
                        conditional: bindings.conditional.contains(name)
                            || info.parse == ParseState::Partial,
                        via: Vec::new(),
                        reason: None,
                        method_not_edge: false,
                    };
                }
                return CallResolution {
                    target: Resolved::Unknown,
                    conditional: true,
                    via: Vec::new(),
                    reason: Some("local name is ambiguous".to_string()),
                    method_not_edge: false,
                };
            }
        }
        CallResolution {
            target: Resolved::Unknown,
            conditional: false,
            via: Vec::new(),
            reason: Some("name is not bound by an explicit import or local definition".to_string()),
            method_not_edge: false,
        }
    }

    fn resolve_call(&self, info: &FileInfo, call: &crate::model::CallFact) -> CallResolution {
        let mut res = if call.method {
            self.resolve_method_call(info, call)
        } else {
            self.resolve_free_call(info, call)
        };
        if info.parse == ParseState::Partial {
            res.conditional = true;
            if res.reason.is_none() {
                res.reason = Some("source file has ERROR nodes".to_string());
            }
        }
        if call.cfg.is_some() {
            res.conditional = true;
        }
        res
    }

    fn resolve_free_call(
        &self,
        info: &FileInfo,
        call: &crate::model::CallFact,
    ) -> CallResolution {
        let raw = call.raw.trim();
        let raw = raw.trim_start_matches("::");
        if raw.is_empty() {
            return unknown_call("empty call target");
        }
        let parts: Vec<&str> = raw.split("::").collect();
        if parts.len() == 1 {
            return self.resolve_binding(info, parts[0]);
        }
        let first = parts[0];
        // Alias followed by associated path: `use crate::Type as T; T::f`.
        if let Some(imports) = self.imports.get(&rel_key(&info.rel)) {
            for imp in imports {
                if imp.binding != first || imp.fact.glob {
                    continue;
                }
                let rest = &raw[first.len()..];
                match &imp.target {
                    Resolved::Module(m) => {
                        let candidate = format!("{m}{rest}");
                        let (target, via, cond) = self.resolve_fqn(&candidate);
                        if !matches!(target, Resolved::Unknown) {
                            return CallResolution {
                                target,
                                conditional: cond || imp.conditional || call.cfg.is_some(),
                                via,
                                reason: None,
                                method_not_edge: false,
                            };
                        }
                    }
                    Resolved::Symbol(fqn) => {
                        let candidate = format!("{fqn}{rest}");
                        let (target, via, cond) = self.resolve_fqn(&candidate);
                        if !matches!(target, Resolved::Unknown) {
                            return CallResolution {
                                target,
                                conditional: cond || imp.conditional || call.cfg.is_some(),
                                via,
                                reason: None,
                                method_not_edge: false,
                            };
                        }
                    }
                    _ => {}
                }
            }
        }
        // A glob import brings names into scope: `use fractal_mem::*;` then
        // `HostSession::new` must resolve through the imported binding.
        if let Some(rest) = raw.strip_prefix(first) {
            if let Some(imports) = self.imports.get(&rel_key(&info.rel)) {
                for imp in imports {
                    if !imp.fact.glob {
                        continue;
                    }
                    let Resolved::Module(m) = &imp.target else {
                        continue;
                    };
                    let Some(bindings) = self.module_bindings.get(m) else {
                        continue;
                    };
                    let Some(targets) = bindings.map.get(first) else {
                        continue;
                    };
                    if targets.len() != 1 {
                        continue;
                    }
                    let candidate = match &targets[0] {
                        Resolved::Symbol(fqn) => format!("{fqn}{rest}"),
                        Resolved::Module(module) => format!("{module}{rest}"),
                        _ => continue,
                    };
                    let (target, via, cond) = self.resolve_fqn(&candidate);
                    if !matches!(target, Resolved::Unknown | Resolved::External(_)) {
                        return CallResolution {
                            target,
                            conditional: cond
                                || imp.conditional
                                || bindings.conditional.contains(first)
                                || call.cfg.is_some(),
                            via,
                            reason: None,
                            method_not_edge: false,
                        };
                    }
                }
            }
        }
        if first == "crate" || first == "self" || first == "super" {
            if let Some(candidate) = self.absolute_candidate(info, raw) {
                let (target, via, cond) = self.resolve_fqn(&candidate);
                if !matches!(target, Resolved::Unknown) {
                    return CallResolution {
                        target,
                        conditional: cond || call.cfg.is_some(),
                        via,
                        reason: None,
                        method_not_edge: false,
                    };
                }
            }
        }
        if let Some(target_module) = self
            .local_modules
            .get(&rel_key(&info.rel))
            .and_then(|m| m.get(first))
        {
            let rest = &raw[first.len()..];
            let candidate = format!("{target_module}{rest}");
            let (target, via, cond) = self.resolve_fqn(&candidate);
            if !matches!(target, Resolved::Unknown) {
                return CallResolution {
                    target,
                    conditional: cond || call.cfg.is_some(),
                    via,
                    reason: None,
                    method_not_edge: false,
                };
            }
        }
        // Local associated function: `Type::new` or `module::Type::new`.
        let local = format!("{}::{raw}", info.module);
        let (target, via, cond) = self.resolve_fqn(&local);
        if !matches!(target, Resolved::Unknown) {
            return CallResolution {
                target,
                conditional: cond || call.cfg.is_some(),
                via,
                reason: None,
                method_not_edge: false,
            };
        }
        let (target, via, cond) = self.resolve_fqn(raw);
        if !matches!(target, Resolved::Unknown) {
            return CallResolution {
                target,
                conditional: cond || call.cfg.is_some(),
                via,
                reason: None,
                method_not_edge: false,
            };
        }
        // Last chance: the first segment may be an imported module alias.
        if let Some((res, via, cond)) = self.try_binding_prefix(info, raw) {
            return CallResolution {
                target: res,
                conditional: cond || call.cfg.is_some(),
                via,
                reason: None,
                method_not_edge: false,
            };
        }
        unknown_call("call path did not resolve to a known local symbol")
    }

    fn resolve_method_call(
        &self,
        info: &FileInfo,
        call: &crate::model::CallFact,
    ) -> CallResolution {
        let name = &call.name;
        let candidates = self.symbols_by_name.get(name).cloned().unwrap_or_default();
        let mut methods: Vec<&SymbolRef> = candidates
            .iter()
            .filter_map(|fqn| self.symbols.get(fqn))
            .filter(|s| s.fact.kind == "method")
            .collect();
        methods.sort_by(|a, b| a.fqn.cmp(&b.fqn));
        if methods.is_empty() {
            // A free function with the same spelling is *not* a consumer of a
            // method call. Record the distinction instead of dropping it.
            let free = candidates
                .iter()
                .filter_map(|fqn| self.symbols.get(fqn))
                .any(|s| s.fact.kind == "fn");
            return CallResolution {
                target: Resolved::Unknown,
                conditional: false,
                via: Vec::new(),
                reason: Some(if free {
                    "method call cannot resolve to a free function with the same name".to_string()
                } else {
                    "receiver type and method definition are not resolved".to_string()
                }),
                method_not_edge: free,
            };
        }
        if methods.len() > 1 {
            return CallResolution {
                target: Resolved::Unknown,
                conditional: true,
                via: Vec::new(),
                reason: Some("method name is ambiguous across local types".to_string()),
                method_not_edge: false,
            };
        }
        let method = methods[0];
        let receiver = call.receiver.as_deref().unwrap_or("");
        let type_name = method.fact.impl_type.as_deref().unwrap_or("");
        let receiver_matches = !type_name.is_empty()
            && (receiver == type_name
                || receiver.ends_with(type_name)
                || receiver.contains(&format!("<{type_name}"))
                || receiver.contains(&format!("[{type_name}"))
                || (receiver == "Self")
                || (receiver.ends_with(&format!("::{type_name}"))));
        if receiver_matches {
            CallResolution {
                target: Resolved::Symbol(method.fqn.clone()),
                conditional: info.parse == ParseState::Partial || call.cfg.is_some(),
                via: Vec::new(),
                reason: None,
                method_not_edge: false,
            }
        } else {
            CallResolution {
                target: Resolved::Unknown,
                conditional: true,
                via: Vec::new(),
                reason: Some(format!(
                    "method `{name}` exists on `{type_name}` but receiver type is not resolved"
                )),
                method_not_edge: false,
            }
        }
    }

    // ---- all code edges ---------------------------------------------------

    pub fn code_edges(&self) -> Vec<EdgeView> {
        let mut edges = Vec::new();
        for (key, imports) in &self.imports {
            let Some(info) = self.infos.get(key) else {
                continue;
            };
            for imp in imports {
                let (to, status) = self.edge_target(&imp.target, imp.conditional);
                let Some(to) = to else {
                    continue;
                };
                let kind = if imp.fact.public { "reexport" } else { "use" };
                let mut basis = format!("{} `{}`", if imp.fact.public { "pub use" } else { "use" }, imp.fact.raw);
                if !imp.via.is_empty() {
                    basis.push_str(&format!("; via {}", imp.via.join(" -> ")));
                }
                edges.push(EdgeView {
                    kind: kind.to_string(),
                    from: Loc::at(info.rel.clone(), imp.fact.line),
                    to,
                    status,
                    basis,
                    condition: imp.fact.cfg.clone().or_else(|| {
                        if imp.conditional {
                            Some("conditional import/re-export".to_string())
                        } else {
                            None
                        }
                    }),
                    depth: 1,
                    transitive: false,
                    via: imp.via.clone(),
                    public: imp.fact.public,
                });
            }
        }
        for (key, info) in &self.infos {
            let Some(f) = self.files.get(key) else {
                continue;
            };
            for call in &f.calls {
                let res = self.resolve_call(info, call);
                let (to, status) = self.edge_target(&res.target, res.conditional);
                let Some(to) = to else {
                    continue;
                };
                let mut basis = format!("call `{}`", call.raw);
                if !res.via.is_empty() {
                    basis.push_str(&format!("; via {}", res.via.join(" -> ")));
                }
                edges.push(EdgeView {
                    kind: "call".to_string(),
                    from: Loc::at(info.rel.clone(), call.line),
                    to,
                    status,
                    basis,
                    condition: call.cfg.clone(),
                    depth: 1,
                    transitive: false,
                    via: res.via,
                    public: false,
                });
            }
            for m in &f.mods {
                if m.inline {
                    continue;
                }
                let target = if let Some(attr) = &m.path_attr {
                    normalize_join(&info.rel, attr)
                } else {
                    mod_file_candidates(&info.rel, &m.name)
                        .into_iter()
                        .find(|c| self.has_file(c))
                        .unwrap_or_default()
                };
                if target.is_empty() {
                    continue;
                }
                edges.push(EdgeView {
                    kind: "mod".to_string(),
                    from: Loc::at(info.rel.clone(), m.line),
                    to: EdgeTarget {
                        path: Some(target),
                        ..Default::default()
                    },
                    status: if info.parse == ParseState::Partial {
                        "partial".to_string()
                    } else if m.cfg.is_some() {
                        "conditional".to_string()
                    } else {
                        "resolved".to_string()
                    },
                    basis: format!("mod `{}`", m.name),
                    condition: m.cfg.clone(),
                    depth: 1,
                    transitive: false,
                    via: Vec::new(),
                    public: false,
                });
            }
            for inc in &f.includes {
                let target = inc
                    .literal
                    .as_deref()
                    .map(|lit| normalize_join(&info.rel, lit))
                    .filter(|p| self.has_file(p));
                if let Some(target) = target {
                    edges.push(EdgeView {
                        kind: "include".to_string(),
                        from: Loc::at(info.rel.clone(), inc.line),
                        to: EdgeTarget {
                            path: Some(target),
                            ..Default::default()
                        },
                        status: if inc.generated { "partial" } else { "resolved" }.to_string(),
                        basis: format!("include!({})", inc.raw),
                        condition: inc.cfg.clone(),
                        depth: 1,
                        transitive: false,
                        via: Vec::new(),
                        public: false,
                    });
                }
            }
            for p in &f.path_attrs {
                let target = normalize_join(&info.rel, &p.path);
                if !self.has_file(&target) {
                    continue;
                }
                edges.push(EdgeView {
                    kind: "path_attr".to_string(),
                    from: Loc::at(info.rel.clone(), p.line),
                    to: EdgeTarget {
                        path: Some(target),
                        ..Default::default()
                    },
                    status: "resolved".to_string(),
                    basis: format!("#[path = {:?}]", p.path),
                    condition: None,
                    depth: 1,
                    transitive: false,
                    via: Vec::new(),
                    public: false,
                });
            }
        }
        // Package path dependencies (manifest edge). The registry remains the
        // authority for obligations; this edge only describes manifest structure.
        for pkg in &self.data.packages {
            for dep in &pkg.deps {
                let Some(path) = &dep.path else {
                    continue;
                };
                let manifest = normalize_join(
                    &pkg.manifest,
                    &format!("{}/Cargo.toml", path.trim_end_matches('/')),
                );
                let target = self.package_by_manifest.get(&rel_key(&manifest));
                let to = if let Some(t) = target {
                    EdgeTarget {
                        package: Some(t.name.clone()),
                        path: Some(t.manifest.clone()),
                        ..Default::default()
                    }
                } else {
                    EdgeTarget {
                        package: Some(dep.name.clone()),
                        path: Some(manifest.clone()),
                        ..Default::default()
                    }
                };
                edges.push(EdgeView {
                    kind: "pkg".to_string(),
                    from: Loc::file(pkg.manifest.clone()),
                    to,
                    status: if target.is_some() { "resolved" } else { "unknown" }.to_string(),
                    basis: format!(
                        "path dependency `{} = {{ path = {:?} }}`",
                        dep.name, path
                    ),
                    condition: None,
                    depth: 1,
                    transitive: false,
                    via: Vec::new(),
                    public: false,
                });
            }
        }
        edges.sort_by(|a, b| {
            a.from
                .path
                .cmp(&b.from.path)
                .then_with(|| a.from.line.cmp(&b.from.line))
                .then_with(|| a.kind.cmp(&b.kind))
                .then_with(|| format!("{:?}", a.to).cmp(&format!("{:?}", b.to)))
        });
        edges.dedup_by(|a, b| {
            a.kind == b.kind
                && a.from.path == b.from.path
                && a.from.line == b.from.line
                && a.to.path == b.to.path
                && a.to.symbol == b.to.symbol
                && a.to.package == b.to.package
        });
        edges
    }

    fn edge_target(&self, target: &Resolved, conditional: bool) -> (Option<EdgeTarget>, String) {
        let status = if conditional {
            "conditional"
        } else {
            "resolved"
        };
        match target {
            Resolved::Symbol(fqn) => {
                if let Some(sym) = self.symbols.get(fqn) {
                    (
                        Some(EdgeTarget {
                            path: Some(sym.file.clone()),
                            symbol: Some(sym.fqn.clone()),
                            line: Some(sym.fact.line),
                            ..Default::default()
                        }),
                        if sym.fact.cfg.is_some() && !conditional {
                            "conditional".to_string()
                        } else {
                            status.to_string()
                        },
                    )
                } else {
                    (None, "unknown".to_string())
                }
            }
            Resolved::Module(m) => {
                if let Some(file) = self.modules.get(m) {
                    (
                        Some(EdgeTarget {
                            path: Some(file.clone()),
                            ..Default::default()
                        }),
                        status.to_string(),
                    )
                } else {
                    (None, "unknown".to_string())
                }
            }
            Resolved::External(e) => (
                Some(EdgeTarget {
                    symbol: Some(e.clone()),
                    ..Default::default()
                }),
                "unknown".to_string(),
            ),
            Resolved::Unknown => (None, "unknown".to_string()),
        }
    }

    // ---- target lookup ----------------------------------------------------

    pub fn find_target(&self, requested: &str) -> TargetMatch {
        let req = requested.trim();
        if req.is_empty() {
            return TargetMatch::NotFound;
        }
        // A file path, optionally followed by `::Symbol`.
        let mut path_part = req.replace('\\', "/");
        let mut symbol_part = None;
        if let Some((before, after)) = req.rsplit_once("::")
            && (before.ends_with(".rs")
                || before.ends_with(".slint")
                || before.ends_with(".md")
                || before.contains('/'))
        {
            path_part = before.replace('\\', "/");
            symbol_part = Some(after.to_string());
        }
        let path_key_req = rel_key(path_part.trim_start_matches("./"));
        if self.files.contains_key(&path_key_req) {
            let rel = self.files[&path_key_req].rel.clone();
            if let Some(symbol) = symbol_part {
                let candidates: Vec<String> = self
                    .symbols_by_file
                    .get(&path_key_req)
                    .cloned()
                    .unwrap_or_default()
                    .into_iter()
                    .filter(|fqn| {
                        fqn.ends_with(&format!("::{symbol}"))
                            || self
                                .symbols
                                .get(fqn)
                                .map(|s| s.fact.name == symbol)
                                .unwrap_or(false)
                    })
                    .collect();
                return match candidates.len() {
                    0 => TargetMatch::NotFound,
                    1 => TargetMatch::Symbol(candidates[0].clone()),
                    _ => TargetMatch::Ambiguous(candidates),
                };
            }
            return TargetMatch::File(rel);
        }
        // Basename of a unique file.
        if !req.contains('/') && !req.contains("::") {
            let mut hits: Vec<String> = self
                .files
                .values()
                .filter(|f| {
                    f.rel.rsplit('/').next().unwrap_or("") == req
                        || f.rel.rsplit('/').next().unwrap_or("").eq_ignore_ascii_case(req)
                })
                .map(|f| f.rel.clone())
                .collect();
            hits.sort();
            hits.dedup();
            if hits.len() == 1 {
                return TargetMatch::File(hits.remove(0));
            }
            if hits.len() > 1 {
                return TargetMatch::Ambiguous(hits);
            }
        }
        // Exact fqn or unique suffix/name.
        if let Some(sym) = self.symbols.get(req) {
            return TargetMatch::Symbol(sym.fqn.clone());
        }
        // `pub use host::HostSession` is the name callers write
        // (`fractal_mem::HostSession`). The definition stays at the underlying
        // symbol; the re-export edge is still reported as a consumer.
        if let Some(hit) = self.reexport_symbol(req) {
            return hit;
        }
        let mut hits: Vec<String> = self
            .symbols
            .values()
            .filter(|s| {
                s.fqn == req
                    || s.fqn.ends_with(&format!("::{req}"))
                    || s.fact.name == req
            })
            .map(|s| s.fqn.clone())
            .collect();
        hits.sort();
        hits.dedup();
        if hits.len() == 1 {
            return TargetMatch::Symbol(hits.remove(0));
        }
        if hits.len() > 1 {
            return TargetMatch::Ambiguous(hits);
        }
        if let Some(pkg) = self.packages_by_name.get(&normalize_crate(req)) {
            return TargetMatch::Package(pkg.name.clone());
        }
        TargetMatch::NotFound
    }

    pub fn target_files(&self, target: &TargetMatch) -> BTreeSet<String> {
        match target {
            TargetMatch::File(f) => BTreeSet::from([rel_key(f)]),
            TargetMatch::Symbol(fqn) => self
                .symbols
                .get(fqn)
                .map(|s| BTreeSet::from([rel_key(&s.file)]))
                .unwrap_or_default(),
            TargetMatch::Package(p) => {
                let mut out = BTreeSet::new();
                for (key, info) in &self.infos {
                    if info.package.as_deref() == Some(p.as_str()) {
                        out.insert(key.clone());
                    }
                }
                out
            }
            _ => BTreeSet::new(),
        }
    }

    pub fn target_symbols(&self, target: &TargetMatch) -> BTreeSet<String> {
        match target {
            TargetMatch::Symbol(fqn) => BTreeSet::from([fqn.clone()]),
            TargetMatch::File(f) => self
                .symbols_by_file
                .get(&rel_key(f))
                .cloned()
                .unwrap_or_default()
                .into_iter()
                .collect(),
            TargetMatch::Package(p) => {
                let mut out = BTreeSet::new();
                for (file, list) in &self.symbols_by_file {
                    if self
                        .infos
                        .get(file)
                        .and_then(|i| i.package.as_deref())
                        .is_some_and(|name| name == p)
                    {
                        out.extend(list.iter().cloned());
                    }
                }
                out
            }
            _ => BTreeSet::new(),
        }
    }

    pub fn target_view(&self, requested: &str, target: &TargetMatch) -> TargetView {
        match target {
            TargetMatch::File(f) => TargetView {
                kind: "file".to_string(),
                requested: requested.to_string(),
                path: Some(f.clone()),
                package: self.package_of_file(f),
                ..Default::default()
            },
            TargetMatch::Symbol(fqn) => {
                let sym = self.symbols.get(fqn);
                TargetView {
                    kind: "symbol".to_string(),
                    requested: requested.to_string(),
                    path: sym.map(|s| s.file.clone()),
                    symbol: Some(fqn.clone()),
                    package: sym.and_then(|s| self.package_of_file(&s.file)),
                    cfg: sym.and_then(|s| s.fact.cfg.clone()),
                    ..Default::default()
                }
            }
            TargetMatch::Package(p) => TargetView {
                kind: "package".to_string(),
                requested: requested.to_string(),
                package: Some(p.clone()),
                ..Default::default()
            },
            TargetMatch::Ambiguous(c) => TargetView {
                kind: "ambiguous".to_string(),
                requested: requested.to_string(),
                ambiguous: c.clone(),
                ..Default::default()
            },
            TargetMatch::NotFound => TargetView {
                kind: "not_found".to_string(),
                requested: requested.to_string(),
                ..Default::default()
            },
        }
    }

    pub fn package_of_file(&self, rel: &str) -> Option<String> {
        if let Some(info) = self.infos.get(&rel_key(rel)) {
            if info.package.is_some() {
                return info.package.clone();
            }
        }
        // Non-Rust files (docs, Slint, manifests) still belong to the package
        // whose directory contains them. This is path attribution, not a claim
        // that the file is compiled into that crate.
        let key = rel_key(rel);
        let mut best: Option<(usize, String)> = None;
        for pkg in self.data.packages.iter() {
            let dir = pkg
                .root_dir
                .clone()
                .unwrap_or_else(|| {
                    pkg.manifest
                        .rsplit_once('/')
                        .map(|(d, _)| d.to_string())
                        .unwrap_or_default()
                })
                .trim_matches('/')
                .to_string();
            if dir.is_empty() {
                continue;
            }
            let prefix = format!("{}/", rel_key(&dir));
            if key.starts_with(&prefix) {
                let len = dir.len();
                if best.as_ref().map(|(l, _)| len > *l).unwrap_or(true) {
                    best = Some((len, pkg.name.clone()));
                }
            }
        }
        best.map(|(_, name)| name)
    }

    pub fn package_manifest(&self, package: &str) -> Option<String> {
        self.packages_by_name
            .get(&normalize_crate(package))
            .map(|p| p.manifest.clone())
    }

    fn path_exists_or_dir(&self, rel: &str) -> bool {
        let key = rel_key(rel);
        if self.files.contains_key(&key) {
            return true;
        }
        let prefix = format!("{key}/");
        self.files.keys().any(|k| k.starts_with(&prefix))
    }

    // ---- docs / registry / Slint -----------------------------------------

    pub fn doc_edges_for(&self, target: &TargetMatch) -> (Vec<EdgeView>, Vec<UnknownView>) {
        let mut edges = Vec::new();
        let mut unknowns = Vec::new();
        let target_files = self.target_files(target);
        let target_symbols = self.target_symbols(target);
        let target_name = match target {
            TargetMatch::Symbol(fqn) => fqn.rsplit("::").next().unwrap_or("").to_string(),
            TargetMatch::File(f) => f
                .rsplit('/')
                .next()
                .unwrap_or("")
                .trim_end_matches(".rs")
                .trim_end_matches(".md")
                .trim_end_matches(".slint")
                .to_string(),
            _ => String::new(),
        };
        for (key, f) in &self.files {
            if f.kind != FileKind::Markdown {
                continue;
            }
            for link in &f.doc_links {
                let resolved = resolve_doc_path(&f.rel, &link.target);
                let exists = resolved
                    .as_deref()
                    .map(|r| self.path_exists_or_dir(r))
                    .unwrap_or(false);
                let matches = match &resolved {
                    Some(rel) => target_files.contains(&rel_key(rel)),
                    None => false,
                };
                if matches {
                    edges.push(EdgeView {
                        kind: "doc_link".to_string(),
                        from: Loc::at(f.rel.clone(), link.line),
                        to: EdgeTarget {
                            path: resolved.clone(),
                            ..Default::default()
                        },
                        status: "resolved".to_string(),
                        basis: format!("markdown link [{}]({})", link.text, link.target),
                        condition: Some("document reference, not a code dependency".to_string()),
                        depth: 1,
                        transitive: false,
                        via: Vec::new(),
                        public: false,
                    });
                } else if !exists
                    && !target_name.is_empty()
                    && link.target.contains(&target_name)
                {
                    unknowns.push(UnknownView {
                        kind: "doc_link".to_string(),
                        path: Some(f.rel.clone()),
                        line: Some(link.line),
                        name: Some(link.target.clone()),
                        reason: "markdown link target does not exist in the declared snapshot"
                            .to_string(),
                        status: "unknown".to_string(),
                    });
                }
            }
            for mention in &f.doc_mentions {
                let (matched, resolved, conditional) =
                    self.match_mention(f, mention, &target_files, &target_symbols, &target_name);
                if matched {
                    edges.push(EdgeView {
                        kind: "doc_mention".to_string(),
                        from: Loc::at(f.rel.clone(), mention.line),
                        to: EdgeTarget {
                            path: resolved.clone(),
                            symbol: mention
                                .text
                                .contains("::")
                                .then(|| mention.text.clone()),
                            ..Default::default()
                        },
                        status: if conditional { "conditional" } else { "resolved" }.to_string(),
                        basis: format!("document mention `{}` ({})", mention.text, mention.kind),
                        condition: Some(
                            "prose/inline-code mention; not a resolver-confirmed dependency"
                                .to_string(),
                        ),
                        depth: 1,
                        transitive: false,
                        via: Vec::new(),
                        public: false,
                    });
                }
            }
            let _ = key;
        }
        // Slint generated naming convention. A lone call that also names a
        // local method (`host.set_context` vs `HostSession::set_context`) is
        // not a binding. A receiver used with the generated API — several
        // generated names, or one name that is not a local method — stays
        // conditional.
        if let TargetMatch::File(slint_file) = target {
            if slint_file.ends_with(".slint") {
                if let Some(decls) = self.files.get(&rel_key(slint_file)).map(|f| &f.slint_decls) {
                    let local_methods: BTreeSet<String> = self
                        .symbols
                        .values()
                        .filter(|s| s.fact.kind == "method")
                        .map(|s| s.fact.name.clone())
                        .collect();
                    let mut cluster: BTreeMap<(String, String), BTreeSet<String>> = BTreeMap::new();
                    for (key, f) in &self.files {
                        if f.kind != FileKind::Rust {
                            continue;
                        }
                        for call in &f.calls {
                            if !call.method {
                                continue;
                            }
                            if !decls.iter().any(|decl| slint_name_matches(call, decl)) {
                                continue;
                            }
                            cluster
                                .entry((key.clone(), receiver_key(call)))
                                .or_default()
                                .insert(call.name.clone());
                        }
                    }
                    for (key, f) in &self.files {
                        if f.kind != FileKind::Rust {
                            continue;
                        }
                        for call in &f.calls {
                            if !call.method {
                                continue;
                            }
                            let names = cluster
                                .get(&(key.clone(), receiver_key(call)))
                                .map(|set| set.len())
                                .unwrap_or(0);
                            if names < 2 && local_methods.contains(&call.name) {
                                continue;
                            }
                            for decl in decls {
                                if !slint_name_matches(call, decl) {
                                    continue;
                                }
                                edges.push(EdgeView {
                                    kind: "slint_binding".to_string(),
                                    from: Loc::at(f.rel.clone(), call.line),
                                    to: EdgeTarget {
                                        path: Some(slint_file.clone()),
                                        line: Some(decl.line),
                                        ..Default::default()
                                    },
                                    status: "conditional".to_string(),
                                    basis: format!(
                                        "generated {} `{}` -> Slint {} `{}`",
                                        call.name, call.name, decl.kind, decl.name
                                    ),
                                    condition: Some(
                                        "name-convention binding; not verified compiler semantics"
                                            .to_string(),
                                    ),
                                    depth: 1,
                                    transitive: false,
                                    via: Vec::new(),
                                    public: false,
                                });
                            }
                        }
                    }
                }
            }
        }
        edges.sort_by(|a, b| {
            a.from
                .path
                .cmp(&b.from.path)
                .then_with(|| a.from.line.cmp(&b.from.line))
                .then_with(|| a.kind.cmp(&b.kind))
        });
        edges.dedup_by(|a, b| {
            a.kind == b.kind
                && a.from.path == b.from.path
                && a.from.line == b.from.line
                && a.to.path == b.to.path
                && a.to.line == b.to.line
        });
        (edges, unknowns)
    }

    fn match_mention(
        &self,
        doc: &FileFacts,
        mention: &DocMentionFact,
        target_files: &BTreeSet<String>,
        target_symbols: &BTreeSet<String>,
        _target_name: &str,
    ) -> (bool, Option<String>, bool) {
        let text = mention.text.trim();
        if text.is_empty() {
            return (false, None, false);
        }
        if mention.kind == "path" {
            let rel = resolve_doc_path(&doc.rel, text);
            if let Some(rel) = rel {
                if target_files.contains(&rel_key(&rel)) {
                    return (true, Some(rel), false);
                }
                for tf in target_files {
                    if rel_key(&rel).starts_with(&format!("{tf}/")) {
                        return (true, Some(rel), true);
                    }
                }
            }
            // An unresolved mention is a consumer only when it names this
            // file's relative path. A same-stem historical path
            // (`fc-hire/place/dsh/host` vs `mem/src/host.rs`) is not a link.
            for tf in target_files {
                let target_rel = self
                    .files
                    .get(tf)
                    .map(|f| f.rel.replace('\\', "/"))
                    .unwrap_or_else(|| tf.replace('\\', "/"));
                if path_text_names(text, &target_rel) {
                    return (true, Some(target_rel), true);
                }
            }
            return (false, None, false);
        }
        // Symbol mention: exact final segment, or a qualified suffix.
        let last = text.rsplit("::").next().unwrap_or(text);
        if target_symbols.iter().any(|fqn| {
            fqn == text
                || fqn.ends_with(&format!("::{text}"))
                || fqn.rsplit("::").next().map(|n| n == last).unwrap_or(false)
        }) {
            return (true, None, true);
        }
        (false, None, false)
    }

    pub fn contracts_for(&self, target: &TargetMatch) -> (Vec<ContractView>, Vec<CheckView>) {
        let target_files = self.target_files(target);
        let target_symbols = self.target_symbols(target);
        let (target_name, target_stem) = match target {
            TargetMatch::Symbol(fqn) => {
                let name = fqn.rsplit("::").next().unwrap_or("").to_string();
                (name.clone(), name)
            }
            TargetMatch::File(f) => {
                let base = f.rsplit('/').next().unwrap_or("").to_string();
                let stem = base.split('.').next().unwrap_or("").to_string();
                (base, stem)
            }
            TargetMatch::Package(p) => (p.clone(), p.clone()),
            _ => (String::new(), String::new()),
        };
        let target_package = match target {
            TargetMatch::Symbol(fqn) => self
                .symbols
                .get(fqn)
                .and_then(|s| self.package_of_file(&s.file)),
            TargetMatch::File(f) => self.package_of_file(f),
            TargetMatch::Package(p) => Some(p.clone()),
            _ => None,
        };
        let mut contracts = Vec::new();
        let mut checks = Vec::new();
        for f in self.data.facts.iter().filter(|f| f.kind == FileKind::Markdown) {
            for row in &f.registry {
                if !f.rel.ends_with("DEPENDENCIES.md") {
                    continue;
                }
                if let Some((status, matched)) = self.match_registry_row(
                    row,
                    &target_files,
                    &target_symbols,
                    &target_name,
                    &target_stem,
                    target_package.as_deref(),
                ) {
                    contracts.push(ContractView {
                        id: row.id.clone(),
                        source: Loc::at(f.rel.clone(), row.line),
                        surfaces: row.surfaces.clone(),
                        owner_trigger: row.owner_trigger.clone(),
                        check: row.check.clone(),
                        status: status.to_string(),
                        basis: format!(
                            "registry row {} ({}); matched {}",
                            row.id,
                            f.rel,
                            matched
                        ),
                        condition: (status == "conditional").then(|| {
                            "registry surface is prose/prefix, not an exact symbol binding".to_string()
                        }),
                    });
                    if let Some(command) = command_from_text(&row.check) {
                        checks.push(CheckView {
                            command,
                            source: Loc::at(f.rel.clone(), row.line),
                            status: "suggested".to_string(),
                            why: format!("registry row {} relates to the target", row.id),
                            condition: Some("fgraph did not run this check".to_string()),
                            not_run: true,
                        });
                    }
                }
            }
            // The package README is the current check list. A one-off result
            // under the package tree is not. A document that names the target
            // path can still suggest its own commands. None of these are run.
            let related_doc = target_package
                .as_deref()
                .is_some_and(|pkg| self.is_package_readme(&f.rel, pkg))
                || target_files.iter().any(|tf| {
                    self.files
                        .get(tf)
                        .map(|target_file| doc_mentions_file(f, &target_file.rel))
                        .unwrap_or(false)
                });
            if related_doc {
                for cmd in &f.doc_commands {
                    checks.push(CheckView {
                        command: cmd.command.clone(),
                        source: Loc::at(f.rel.clone(), cmd.line),
                        status: "suggested".to_string(),
                        why: format!("document check in {}", f.rel),
                        condition: Some("fgraph did not run this check".to_string()),
                        not_run: true,
                    });
                }
            }
        }
        // Deduplicate contracts/checks deterministically.
        contracts.sort_by(|a, b| {
            a.id.cmp(&b.id)
                .then_with(|| a.source.path.cmp(&b.source.path))
                .then_with(|| a.source.line.cmp(&b.source.line))
        });
        contracts.dedup_by(|a, b| a.id == b.id && a.source.path == b.source.path && a.source.line == b.source.line);
        checks.sort_by(|a, b| {
            a.command
                .cmp(&b.command)
                .then_with(|| a.source.path.cmp(&b.source.path))
                .then_with(|| a.source.line.cmp(&b.source.line))
        });
        checks.dedup_by(|a, b| a.command == b.command && a.source.path == b.source.path && a.source.line == b.source.line);
        (contracts, checks)
    }

    fn is_package_readme(&self, doc_rel: &str, package: &str) -> bool {
        let Some(pkg) = self.packages_by_name.get(&normalize_crate(package)) else {
            return false;
        };
        let dir = pkg.root_dir.clone().unwrap_or_else(|| {
            pkg.manifest
                .rsplit_once('/')
                .map(|(d, _)| d.to_string())
                .unwrap_or_default()
        });
        let readme = if dir.trim_matches('/').is_empty() {
            "README.md".to_string()
        } else {
            format!("{}/README.md", dir.trim_matches('/'))
        };
        rel_key(doc_rel) == rel_key(&readme)
    }

    /// A public re-export path, or a name brought in by `pub use module::*`.
    fn reexport_symbol(&self, req: &str) -> Option<TargetMatch> {
        if let Some(re) = self.reexports.get(req) {
            if let Resolved::Symbol(fqn) = &re.target {
                if self.symbols.contains_key(fqn) {
                    return Some(TargetMatch::Symbol(fqn.clone()));
                }
            }
        }
        let (module, name) = req.rsplit_once("::")?;
        let mut hits = Vec::new();
        for (origin, target_mod) in &self.glob_reexports {
            if origin != module {
                continue;
            }
            let candidate = format!("{target_mod}::{name}");
            if self.symbols.contains_key(&candidate) {
                hits.push(candidate);
                continue;
            }
            if let Some(re) = self.reexports.get(&candidate) {
                if let Resolved::Symbol(fqn) = &re.target {
                    if self.symbols.contains_key(fqn) {
                        hits.push(fqn.clone());
                    }
                }
            }
        }
        hits.sort();
        hits.dedup();
        match hits.len() {
            0 => None,
            1 => Some(TargetMatch::Symbol(hits.remove(0))),
            _ => Some(TargetMatch::Ambiguous(hits)),
        }
    }

    fn match_registry_row(
        &self,
        row: &RegistryRowFact,
        target_files: &BTreeSet<String>,
        target_symbols: &BTreeSet<String>,
        target_name: &str,
        target_stem: &str,
        target_package: Option<&str>,
    ) -> Option<(&'static str, String)> {
        let mut tokens: Vec<(String, bool)> = Vec::new();
        for t in &row.tokens {
            tokens.push((t.clone(), false));
        }
        for t in &row.links {
            tokens.push((t.clone(), true));
        }
        for (token, is_link) in tokens {
            let normalized = resolve_doc_path_result(&token);
            if let Some(rel) = &normalized {
                if target_files.contains(&rel_key(rel)) {
                    return Some(("resolved", token));
                }
                for tf in target_files {
                    if rel_key(rel) == *tf || rel_key(rel).starts_with(&format!("{tf}/")) {
                        return Some((if is_link { "resolved" } else { "conditional" }, token));
                    }
                    // A registry surface such as `mem/src` is an ancestor of
                    // the exact target file `mem/src/host.rs`.
                    if rel_key(tf).starts_with(&format!("{}/", rel_key(rel))) {
                        return Some(("conditional", token));
                    }
                }
            }
            let bare = token.trim_matches('/').replace('\\', "/");
            if (!target_name.is_empty()
                && (bare == target_name
                    || bare.ends_with(&format!("/{target_name}"))
                    || bare.ends_with(&format!("::{target_name}"))
                    || bare.ends_with(&format!("{target_name}.rs"))
                    || bare
                        .split(['/', ':', ' ', ',', ';'])
                        .any(|part| part == target_name)))
                || (!target_stem.is_empty()
                    && bare
                        .split(['/', ':', ' ', ',', ';'])
                        .any(|part| part == target_stem))
            {
                return Some(("conditional", token));
            }
            if target_symbols.iter().any(|fqn| {
                fqn == &bare || fqn.ends_with(&format!("::{bare}"))
            }) {
                return Some(("conditional", token));
            }
            if let Some(pkg) = target_package {
                let pkg_norm = normalize_crate(pkg);
                if normalize_crate(&bare).contains(&pkg_norm)
                    || bare.contains(&format!("{pkg}/"))
                    || row.surfaces.contains(pkg)
                    || row.owner_trigger.contains(pkg)
                {
                    return Some(("conditional", token));
                }
            }
        }
        // Registry cells are prose; a path/symbol token extractor cannot keep
        // every plain word (for example `model project selection/in_flight`).
        // Search the exact cells for a target word, keeping the conditional
        // status because this is not an exact binding.
        let cells = [row.source.as_str(), row.surfaces.as_str()];
        let needles: Vec<&str> = vec![target_name, target_stem];
        for needle in needles {
            if !needle.is_empty() && cells.iter().any(|cell| word_in(cell, needle)) {
                return Some(("conditional", needle.to_string()));
            }
        }
        None
    }

    pub fn unresolved(&self, target: &TargetMatch) -> Vec<UnknownView> {
        let target_symbols = self.target_symbols(target);
        let target_name = match target {
            TargetMatch::Symbol(fqn) => fqn.rsplit("::").next().unwrap_or("").to_string(),
            TargetMatch::File(f) => f
                .rsplit('/')
                .next()
                .unwrap_or("")
                .split('.')
                .next()
                .unwrap_or("")
                .to_string(),
            TargetMatch::Package(p) => p.clone(),
            _ => String::new(),
        };
        let mut out = Vec::new();
        for (key, info) in &self.infos {
            let Some(f) = self.files.get(key) else {
                continue;
            };
            for call in &f.calls {
                let res = self.resolve_call(info, call);
                if !matches!(res.target, Resolved::Unknown) {
                    continue;
                }
                // For a file target, a receiver variable that happens to share
                // the file stem (`model.clone`, `model.is_empty`) is not an
                // unresolved dependency on that file. Only a method actually
                // defined in the target file can be relevant.
                if matches!(target, TargetMatch::File(_)) && call.method {
                    let method_in_target = target_symbols.iter().any(|fqn| {
                        self.symbols.get(fqn).is_some_and(|s| {
                            s.fact.kind == "method" && s.fact.name == call.name
                        })
                    });
                    if !method_in_target {
                        continue;
                    }
                }
                let name_match = !target_name.is_empty()
                    && (call.name == target_name
                        || call.raw.ends_with(&format!("::{target_name}")));
                let file_match = matches!(target, TargetMatch::File(_))
                    && (call.raw.contains(&target_name));
                if !name_match && !file_match {
                    continue;
                }
                out.push(UnknownView {
                    kind: "unresolved_call".to_string(),
                    path: Some(info.rel.clone()),
                    line: Some(call.line),
                    name: Some(call.raw.clone()),
                    reason: res.reason.unwrap_or_else(|| {
                        "call could not be resolved by deterministic rules".to_string()
                    }),
                    status: "unknown".to_string(),
                });
            }
            for imp in f.imports.iter() {
                let res = self
                    .imports
                    .get(key)
                    .and_then(|list| list.iter().find(|r| r.fact.line == imp.line && r.fact.path == imp.path));
                let unresolved = res
                    .map(|r| matches!(r.target, Resolved::Unknown | Resolved::External(_)))
                    .unwrap_or(true);
                if !unresolved {
                    continue;
                }
                let binding = imp
                    .alias
                    .clone()
                    .unwrap_or_else(|| last_segment(&imp.path).to_string());
                if !target_name.is_empty()
                    && (binding == target_name
                        || imp.path.ends_with(&format!("::{target_name}")))
                {
                    out.push(UnknownView {
                        kind: "unresolved_import".to_string(),
                        path: Some(info.rel.clone()),
                        line: Some(imp.line),
                        name: Some(imp.raw.clone()),
                        reason: "import path is external or outside the declared snapshot"
                            .to_string(),
                        status: "unknown".to_string(),
                    });
                }
            }
            if info.parse == ParseState::Partial {
                out.push(UnknownView {
                    kind: "partial_parse".to_string(),
                    path: Some(info.rel.clone()),
                    line: None,
                    name: None,
                    reason: "tree-sitter reported ERROR nodes; extracted edges are partial"
                        .to_string(),
                    status: "partial".to_string(),
                });
            }
        }
        for m in &self.data.coverage.external_macros {
            out.push(UnknownView {
                kind: "external_macro".to_string(),
                path: None,
                line: None,
                name: Some(m.name.clone()),
                reason: format!(
                    "{} invocation(s) in {} file(s); macro body is outside the index and was not expanded",
                    m.count, m.files
                ),
                status: "unknown".to_string(),
            });
        }
        for ext in &self.data.coverage.unsupported {
            out.push(UnknownView {
                kind: "unsupported_language".to_string(),
                path: None,
                line: None,
                name: Some(ext.ext.clone()),
                reason: format!(
                    "{} file(s) with .{} are outside the supported extractor set",
                    ext.count, ext.ext
                ),
                status: "unknown".to_string(),
            });
        }
        // Repeated receiver-type misses on one file/method are one bounded
        // unknown group, not thousands of identical rows. The first location is
        // kept and the occurrence count is explicit.
        let mut grouped: BTreeMap<(String, String, String), (Option<String>, Option<u32>, usize)> =
            BTreeMap::new();
        let mut kept = Vec::new();
        for u in out.drain(..) {
            if matches!(u.kind.as_str(), "unresolved_call" | "unresolved_import") {
                let key = (
                    u.kind.clone(),
                    u.name.clone().unwrap_or_default(),
                    u.reason.clone(),
                );
                let entry = grouped
                    .entry(key)
                    .or_insert_with(|| (u.path.clone(), u.line, 0));
                entry.2 += 1;
            } else {
                kept.push(u);
            }
        }
        for ((kind, name, reason), (path, line, count)) in grouped {
            let mut reason = reason;
            if count > 1 {
                reason.push_str(&format!(
                    "; {count} occurrences (first at {}:{})",
                    path.clone().unwrap_or_default(),
                    line.unwrap_or(0)
                ));
            }
            kept.push(UnknownView {
                kind,
                path,
                line,
                name: Some(name),
                reason,
                status: "unknown".to_string(),
            });
        }
        out = kept;
        out.sort_by(|a, b| {
            a.kind
                .cmp(&b.kind)
                .then_with(|| a.path.cmp(&b.path))
                .then_with(|| a.line.cmp(&b.line))
                .then_with(|| a.name.cmp(&b.name))
        });
        out.dedup_by(|a, b| {
            a.kind == b.kind && a.path == b.path && a.line == b.line && a.name == b.name
        });
        out
    }

    /// Macro expansion is deliberately not attempted. A macro whose body
    /// mentions the target is a conditional consumer with its own basis.
    fn macro_edges_for(&self, target: &TargetMatch) -> Vec<EdgeView> {
        let target_files = self.target_files(target);
        let target_symbols = self.target_symbols(target);
        let target_name = match target {
            TargetMatch::Symbol(fqn) => fqn.rsplit("::").next().unwrap_or("").to_string(),
            TargetMatch::File(f) => f
                .rsplit('/')
                .next()
                .unwrap_or("")
                .split('.')
                .next()
                .unwrap_or("")
                .to_string(),
            TargetMatch::Package(p) => p.clone(),
            _ => String::new(),
        };
        let mut defs: BTreeMap<String, Vec<&FileFacts>> = BTreeMap::new();
        for f in &self.data.facts {
            if f.kind != FileKind::Rust {
                continue;
            }
            for d in &f.macro_defs {
                defs.entry(d.name.clone()).or_default().push(f);
            }
        }
        let mut out = Vec::new();
        for f in &self.data.facts {
            if f.kind != FileKind::Rust {
                continue;
            }
            for call in &f.macro_calls {
                if matches!(call.name.as_str(), "include" | "include_modules") {
                    continue;
                }
                let Some(candidates) = defs.get(&call.name) else {
                    continue;
                };
                for def_file in candidates {
                    let defs_in_target_file =
                        target_files.contains(&rel_key(&def_file.rel));
                    let mentions_target = target_name.is_empty()
                        || def_file
                            .macro_defs
                            .iter()
                            .filter(|d| d.name == call.name)
                            .any(|d| {
                                d.idents.iter().any(|i| {
                                    i == &target_name
                                        || target_symbols
                                            .iter()
                                            .any(|fqn| fqn.ends_with(&format!("::{i}")))
                                })
                            });
                    if !defs_in_target_file && !mentions_target {
                        continue;
                    }
                    let to = if let Some(sym) = target_symbols.iter().next() {
                        EdgeTarget {
                            path: self.symbols.get(sym).map(|s| s.file.clone()),
                            symbol: Some(sym.clone()),
                            ..Default::default()
                        }
                    } else {
                        EdgeTarget {
                            path: target_files.iter().next().cloned(),
                            ..Default::default()
                        }
                    };
                    out.push(EdgeView {
                        kind: "macro".to_string(),
                        from: Loc::at(f.rel.clone(), call.line),
                        to,
                        status: "conditional".to_string(),
                        basis: format!(
                            "macro `{}!` body mentions the target; expansion is not resolved",
                            call.name
                        ),
                        condition: call.cfg.clone().or_else(|| {
                            Some("macro expansion not performed".to_string())
                        }),
                        depth: 1,
                        transitive: false,
                        via: vec![def_file.rel.clone()],
                        public: false,
                    });
                }
            }
        }
        out.sort_by(|a, b| {
            a.from
                .path
                .cmp(&b.from.path)
                .then_with(|| a.from.line.cmp(&b.from.line))
                .then_with(|| a.to.symbol.cmp(&b.to.symbol))
        });
        out.dedup_by(|a, b| {
            a.from.path == b.from.path
                && a.from.line == b.from.line
                && a.to.path == b.to.path
                && a.to.symbol == b.to.symbol
        });
        out
    }

    /// All code edges that directly or transitively reach `target`.
    pub fn impact_edges(
        &self,
        target: &TargetMatch,
        depth: usize,
        limit: usize,
    ) -> (Vec<EdgeView>, Vec<EdgeView>, Vec<UnknownView>, usize) {
        let all = self.code_edges();
        let target_files = self.target_files(target);
        let target_symbols = self.target_symbols(target);
        let target_package = match target {
            TargetMatch::Package(p) => Some(p.clone()),
            _ => target_files
                .iter()
                .find_map(|f| self.package_of_file(f)),
        };
        let mut direct = Vec::new();
        for e in &all {
            let matched = match target {
                TargetMatch::Package(_) => e.to.package.as_deref() == target_package.as_deref(),
                TargetMatch::Symbol(_) => e
                    .to
                    .symbol
                    .as_ref()
                    .map(|s| target_symbols.contains(s))
                    .unwrap_or(false),
                _ => {
                    let path_match = e
                        .to
                        .path
                        .as_ref()
                        .map(|p| target_files.contains(&rel_key(p)))
                        .unwrap_or(false);
                    let symbol_match = e
                        .to
                        .symbol
                        .as_ref()
                        .map(|s| target_symbols.contains(s))
                        .unwrap_or(false);
                    path_match || symbol_match
                }
            };
            if matched {
                direct.push(e.clone());
            }
        }
        direct.extend(self.macro_edges_for(target));
        // Do not report an edge as a consumer when its source is the target file
        // itself (except a public re-export, which is a contract of the module).
        direct.retain(|e| {
            !target_files.contains(&rel_key(&e.from.path)) || e.kind == "reexport"
        });
        direct.sort_by(|a, b| edge_order(a).cmp(&edge_order(b)));
        direct.dedup_by(|a, b| edge_same(a, b));

        let mut transitive = Vec::new();
        // Only manifest-backed package dependents are transitive here. A
        // file-level "caller of a caller" walk is not justified by the syntax
        // facts and would flood the answer; re-export chains are already shown
        // as direct edges with their via path.
        if depth > 1 {
            if let Some(pkg) = target_package {
                let mut seen_pkgs: BTreeSet<String> = BTreeSet::from([normalize_crate(&pkg)]);
                let mut frontier = vec![normalize_crate(&pkg)];
                for hop in 2..=depth {
                let mut next = Vec::new();
                for e in all.iter().filter(|e| e.kind == "pkg") {
                    let Some(to_pkg) = &e.to.package else {
                        continue;
                    };
                    if !frontier.iter().any(|p| p == &normalize_crate(to_pkg)) {
                        continue;
                    }
                    let from_pkg = self
                        .package_by_manifest
                        .get(&rel_key(&e.from.path))
                        .map(|p| normalize_crate(&p.name));
                    let Some(from_pkg) = from_pkg else {
                        continue;
                    };
                    if seen_pkgs.contains(&from_pkg) {
                        continue;
                    }
                    seen_pkgs.insert(from_pkg.clone());
                    let mut t = e.clone();
                    t.depth = hop;
                    t.transitive = true;
                    t.via = vec![format!("transitive path dependency at hop {hop}")];
                    transitive.push(t);
                    next.push(from_pkg);
                }
                if next.is_empty() {
                    break;
                }
                frontier = next;
            }
        }
        }
        transitive.sort_by(|a, b| edge_order(a).cmp(&edge_order(b)));
        transitive.dedup_by(|a, b| edge_same(a, b));
        let _ = limit;
        let total_edges = direct.len() + transitive.len();
        let unknowns = self.unresolved(target);
        // Truncation happens after document edges are merged, so a doc edge
        // cannot disappear without `truncated_edges`.
        (direct, transitive, unknowns, total_edges)
    }
}

#[derive(Clone, Debug)]
pub enum TargetMatch {
    File(String),
    Symbol(String),
    Package(String),
    Ambiguous(Vec<String>),
    NotFound,
}

fn normalize_crate(name: &str) -> String {
    name.trim().replace('-', "_")
}

fn module_from_src(rest: &str) -> String {
    let mut text = rest.replace('\\', "/");
    if let Some(stripped) = text.strip_suffix(".rs") {
        text = stripped.to_string();
    }
    if text.ends_with("/mod") {
        text.truncate(text.len() - 4);
    }
    text.trim_matches('/').replace('/', "::")
}

fn join_dir(dir: &str, rel: &str) -> String {
    if dir.is_empty() {
        rel.to_string()
    } else {
        format!("{}/{}", dir.trim_end_matches('/'), rel.trim_start_matches('/'))
    }
}

fn normalize_join(base_file: &str, rel: &str) -> String {
    let base_dir = base_file.rsplit_once('/').map(|(d, _)| d).unwrap_or("");
    let joined = if rel.starts_with('/') {
        rel.trim_start_matches('/').to_string()
    } else if base_dir.is_empty() {
        rel.to_string()
    } else {
        format!("{base_dir}/{rel}")
    };
    let normalized = normalize_rel(&joined);
    if normalized == ".." || normalized.starts_with("../") {
        String::new()
    } else {
        normalized
    }
}

fn normalize_rel(path: &str) -> String {
    let normalized = path.replace('\\', "/");
    let mut out: Vec<&str> = Vec::new();
    for part in normalized.split('/') {
        match part {
            "" | "." => {}
            ".." => {
                if out.last().is_some_and(|part| *part != "..") {
                    out.pop();
                } else {
                    // Preserve an escape instead of clamping it to an unrelated
                    // file inside this snapshot. No filesystem path is opened.
                    out.push("..");
                }
            }
            other => out.push(other),
        }
    }
    out.join("/")
}

fn mod_file_candidates(rel: &str, name: &str) -> Vec<String> {
    let (dir, file) = rel.rsplit_once('/').unwrap_or(("", rel));
    let stem = file.trim_end_matches(".rs");
    let module_dir = if matches!(stem, "mod" | "lib" | "main") {
        dir.to_string()
    } else if dir.is_empty() {
        stem.to_string()
    } else {
        format!("{dir}/{stem}")
    };
    let mut out = Vec::new();
    let join = |p: &str| {
        if module_dir.is_empty() {
            p.to_string()
        } else {
            format!("{module_dir}/{p}")
        }
    };
    out.push(join(&format!("{name}.rs")));
    out.push(join(&format!("{name}/mod.rs")));
    out
}

fn last_segment(path: &str) -> &str {
    path.rsplit("::").next().unwrap_or(path)
}

fn parent_module(module: &str) -> String {
    module.rsplit_once("::").map(|(p, _)| p.to_string()).unwrap_or_else(|| module.to_string())
}

fn resolve_doc_path(doc_rel: &str, raw: &str) -> Option<String> {
    let raw = raw.trim();
    if raw.is_empty()
        || raw.starts_with('#')
        || raw.starts_with("http://")
        || raw.starts_with("https://")
        || raw.starts_with("mailto:")
    {
        return None;
    }
    let raw = raw.split('#').next().unwrap_or(raw);
    let raw = raw.split('?').next().unwrap_or(raw);
    let raw = percent_decode(raw.trim_matches('<').trim_matches('>'));
    let joined = if raw.starts_with('/') {
        raw.trim_start_matches('/').to_string()
    } else {
        let dir = doc_rel.rsplit_once('/').map(|(d, _)| d).unwrap_or("");
        if dir.is_empty() {
            raw
        } else {
            format!("{dir}/{raw}")
        }
    };
    let rel = normalize_rel(&joined);
    if rel.is_empty() || rel == ".." || rel.starts_with("../") {
        None
    } else {
        Some(rel)
    }
}

fn resolve_doc_path_result(raw: &str) -> Option<String> {
    resolve_doc_path("", raw)
}

fn percent_decode(value: &str) -> String {
    let bytes = value.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            if let (Some(a), Some(b)) = (hex(bytes[i + 1]), hex(bytes[i + 2])) {
                out.push(a * 16 + b);
                i += 3;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).to_string()
}

fn hex(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

fn slint_name_matches(call: &crate::model::CallFact, decl: &crate::model::SlintDeclFact) -> bool {
    match decl.kind.as_str() {
        "property" => {
            call.name == format!("set_{}", decl.snake) || call.name == format!("get_{}", decl.snake)
        }
        "callback" => call.name == format!("on_{}", decl.snake),
        "function" => call.name == format!("invoke_{}", decl.snake),
        _ => false,
    }
}

/// Leading identifier of a method receiver. `ui.global::<Palette>()` stays
/// with `ui`; an expression that does not start with an identifier stays
/// distinct so unrelated calls are not clustered together.
fn receiver_key(call: &crate::model::CallFact) -> String {
    let raw = call.receiver.as_deref().unwrap_or("").trim();
    let mut key = String::new();
    for c in raw.chars() {
        if c.is_ascii_alphanumeric() || c == '_' {
            key.push(c);
        } else {
            break;
        }
    }
    if key.is_empty() {
        format!("expr:{raw}")
    } else {
        key
    }
}

/// True when `text` is exactly the target's project-relative path.
/// A same stem (`…/host`) or a longer historical copy
/// (`dev/other/window/ui/app.slint`) is not this file.
fn path_text_names(text: &str, target_rel: &str) -> bool {
    let text = text
        .trim()
        .trim_start_matches("./")
        .trim_start_matches('/')
        .replace('\\', "/");
    let target = target_rel
        .trim()
        .trim_start_matches('/')
        .replace('\\', "/");
    !text.is_empty() && text == target
}

fn doc_mentions_file(doc: &FileFacts, target: &str) -> bool {
    doc.doc_links.iter().any(|l| {
        resolve_doc_path(&doc.rel, &l.target)
            .map(|p| p == target)
            .unwrap_or(false)
    }) || doc.doc_mentions.iter().any(|m| {
        m.kind == "path"
            && resolve_doc_path(&doc.rel, &m.text)
                .map(|p| p == target)
                .unwrap_or(false)
    })
}

fn word_in(text: &str, needle: &str) -> bool {
    if needle.is_empty() {
        return false;
    }
    let hay = text.to_lowercase();
    let needle = needle.to_lowercase();
    let mut start = 0;
    while let Some(pos) = hay[start..].find(&needle) {
        let at = start + pos;
        let before = hay[..at].chars().next_back();
        let after = hay[at + needle.len()..].chars().next();
        let boundary =
            |c: Option<char>| c.map(|c| !(c.is_alphanumeric() || c == '_')).unwrap_or(true);
        if boundary(before) && boundary(after) {
            return true;
        }
        start = at + needle.len().max(1);
        if start >= hay.len() {
            break;
        }
    }
    false
}

fn command_from_text(text: &str) -> Option<String> {
    for span in text.split('`') {
        let s = span.trim();
        if s.starts_with("cargo ")
            || s.starts_with("pwsh ")
            || s.starts_with("powershell ")
            || s.starts_with("rustc ")
            || s.starts_with("ctest ")
        {
            return Some(s.to_string());
        }
    }
    let s = text.trim();
    if s.starts_with("cargo ")
        || s.starts_with("pwsh ")
        || s.starts_with("powershell ")
        || s.starts_with("rustc ")
        || s.starts_with("ctest ")
    {
        return Some(s.to_string());
    }
    if let Some(pos) = s.find("cargo ") {
        let rest = &s[pos..];
        if rest.contains("test") || rest.contains("build") || rest.contains("check") {
            return Some(rest.trim().to_string());
        }
    }
    None
}

fn unknown_call(reason: &str) -> CallResolution {
    CallResolution {
        target: Resolved::Unknown,
        conditional: false,
        via: Vec::new(),
        reason: Some(reason.to_string()),
        method_not_edge: false,
    }
}

fn edge_id(e: &EdgeView) -> String {
    format!(
        "{}|{}|{}|{}|{}|{}",
        e.kind,
        e.from.path,
        e.from.line.unwrap_or(0),
        e.to.path.clone().unwrap_or_default(),
        e.to.symbol.clone().unwrap_or_default(),
        e.to.package.clone().unwrap_or_default()
    )
}

fn edge_order(e: &EdgeView) -> (usize, String, u32, String, String) {
    (
        e.depth,
        e.from.path.clone(),
        e.from.line.unwrap_or(0),
        e.kind.clone(),
        e.to.symbol.clone().or(e.to.path.clone()).unwrap_or_default(),
    )
}

fn edge_same(a: &EdgeView, b: &EdgeView) -> bool {
    edge_id(a) == edge_id(b)
}

/// Convenience for the CLI: the target kind string used in the envelope.
pub fn target_kind(target: &TargetMatch) -> &'static str {
    match target {
        TargetMatch::File(_) => "file",
        TargetMatch::Symbol(_) => "symbol",
        TargetMatch::Package(_) => "package",
        TargetMatch::Ambiguous(_) => "ambiguous",
        TargetMatch::NotFound => "not_found",
    }
}

/// Exposed for tests and the CLI to render a readable contract command.
pub fn check_command_for(f: &FileFacts, row: &RegistryRowFact) -> Option<String> {
    let _ = f;
    command_from_text(&row.check)
}

/// Link a check row to a path without asking the caller to duplicate the
/// registry text. Used only by tests/README examples.
pub fn doc_command_text(cmd: &DocCommandFact) -> &str {
    &cmd.command
}

/// Resolve a document link exactly as impact does (public for tests).
pub fn doc_link_target(doc_rel: &str, link: &DocLinkFact) -> Option<String> {
    resolve_doc_path(doc_rel, &link.target)
}
