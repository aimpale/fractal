//! Rust syntax facts via tree-sitter-rust.
//!
//! This module is deliberately one-file: it records definitions, use trees,
//! calls, mod/include/path declarations, macro definitions/calls and cfg guards.
//! It never resolves a name across files.
//!
//! Design rules used below:
//! - everything is derived from tree-sitter nodes and their byte ranges;
//!   comments and string literals are never scanned as code;
//! - the only text parsing is the self-contained `use` tree parser, because the
//!   requested import facts are per-leaf bindings rather than per-declaration;
//! - no source text is retained; raw strings are short, bounded excerpts.
//! - `cfg` is stored as the inner condition text, e.g. `feature = "legacy"`;
//!   multiple guards are joined with ` && `. It is never evaluated.

use crate::model::{
    CallFact, FileFacts, FileKind, GeneratedFact, ImportFact, IncludeFact, MacroCallFact,
    MacroDefFact, ModFact, ParseState, PathAttrFact, SymbolFact,
};
use tree_sitter::{Node, Parser};

const RAW_LIMIT: usize = 300;
const CFG_LIMIT: usize = 240;
const RECEIVER_LIMIT: usize = 200;
const MACRO_ARG_IDENT_LIMIT: usize = 100;
const MACRO_DEF_IDENT_LIMIT: usize = 200;

/// Extract deterministic Rust facts from the raw file bytes.
///
/// The parser is fed the bytes exactly as read (CRLF and non-UTF-8 input
/// included). Malformed input produces `ParseState::Partial` and a best-effort
/// walk; it never panics.
pub fn extract(rel: &str, bytes: &[u8]) -> FileFacts {
    let mut facts = FileFacts::new(rel, FileKind::Rust);

    let mut parser = Parser::new();
    let language: tree_sitter::Language = tree_sitter_rust::LANGUAGE.into();
    if parser.set_language(&language).is_err() {
        facts.parse = ParseState::Partial;
        facts.parse_note = Some("rust language unavailable".to_string());
        return facts;
    }
    let Some(tree) = parser.parse(bytes, None) else {
        facts.parse = ParseState::Partial;
        facts.parse_note = Some("parser produced no tree".to_string());
        return facts;
    };

    let root = tree.root_node();
    let had_error = root.has_error();
    {
        let mut extractor = Extractor {
            rel,
            bytes,
            facts: &mut facts,
        };
        extractor.walk_node(root, None, &[], None, None);
        extractor.build_script_fact();
    }

    if had_error && facts.parse != ParseState::Partial {
        facts.parse = ParseState::Partial;
        if facts.parse_note.is_none() {
            facts.parse_note = Some("syntax error; extracted best-effort facts".to_string());
        }
    }
    facts
}

struct Extractor<'a> {
    rel: &'a str,
    bytes: &'a [u8],
    facts: &'a mut FileFacts,
}

#[derive(Clone, Debug, Default)]
struct AttrInfo {
    cfg: Option<String>,
    path: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum UseTok {
    Ident(String),
    Sep,
    LBrace,
    RBrace,
    Comma,
    Star,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct UseLeaf {
    path: String,
    alias: Option<String>,
    glob: bool,
}

impl<'a> Extractor<'a> {
    // ---- text and position helpers -------------------------------------

    fn node_text(&self, node: Node<'_>) -> String {
        let range = node.byte_range();
        let slice = self.bytes.get(range).unwrap_or_default();
        String::from_utf8_lossy(slice).into_owned()
    }

    fn trimmed_text(&self, node: Node<'_>) -> String {
        self.node_text(node).trim().to_string()
    }

    fn start_line(node: Node<'_>) -> u32 {
        row_to_line(node.start_position().row)
    }

    fn end_line(node: Node<'_>) -> u32 {
        row_to_line(node.end_position().row)
    }

    fn has_visibility(&self, node: Node<'_>) -> bool {
        for i in 0..node.named_child_count() {
            if let Some(child) = node.named_child(i as u32) {
                if child.kind() == "visibility_modifier" {
                    return true;
                }
            }
        }
        false
    }

    fn mark_partial(&mut self, note: &str) {
        self.facts.parse = ParseState::Partial;
        if self.facts.parse_note.is_none() {
            self.facts.parse_note = Some(bound(note, 160));
        }
    }

    // ---- traversal ------------------------------------------------------

    fn walk_children(
        &mut self,
        parent: Node<'_>,
        cfg: Option<&str>,
        mods: &[String],
        impl_type: Option<&str>,
    ) {
        let mut pending_cfg: Vec<String> = Vec::new();
        let mut pending_path: Option<String> = None;
        // `#![cfg(...)]` applies to the enclosing scope, not to one sibling.
        let mut scope_inner_cfg: Vec<String> = Vec::new();

        for i in 0..parent.named_child_count() {
            let Some(child) = parent.named_child(i as u32) else {
                continue;
            };
            match child.kind() {
                // Comments are extras; they must not break attribute adjacency.
                "line_comment" | "block_comment" | "comment" => continue,
                "attribute_item" => {
                    let info = self.read_attribute(child);
                    if let Some(path) = info.path {
                        self.facts.path_attrs.push(PathAttrFact {
                            line: Self::start_line(child),
                            path,
                        });
                        pending_path = self
                            .facts
                            .path_attrs
                            .last()
                            .map(|p| p.path.clone());
                    }
                    if let Some(cond) = info.cfg {
                        if !pending_cfg.contains(&cond) {
                            pending_cfg.push(cond);
                        }
                    }
                    continue;
                }
                "inner_attribute_item" => {
                    let info = self.read_attribute(child);
                    if let Some(cond) = info.cfg {
                        if !scope_inner_cfg.contains(&cond) {
                            scope_inner_cfg.push(cond);
                        }
                    }
                    continue;
                }
                _ => {}
            }

            let effective = combine_cfg(cfg, &scope_inner_cfg, &pending_cfg);
            self.walk_node(
                child,
                effective.as_deref(),
                mods,
                impl_type,
                pending_path.as_deref(),
            );
            pending_cfg.clear();
            pending_path = None;
        }
    }

    fn walk_node(
        &mut self,
        node: Node<'_>,
        cfg: Option<&str>,
        mods: &[String],
        impl_type: Option<&str>,
        path_attr: Option<&str>,
    ) {
        match node.kind() {
            "function_item" | "function_signature_item" => {
                if let Some(name) = self.field_text(node, "name") {
                    let is_method = impl_type.is_some();
                    let qual = qualify(mods, impl_type, &name);
                    self.push_symbol(
                        node,
                        name,
                        if is_method { "method" } else { "fn" },
                        qual,
                        cfg,
                        impl_type,
                    );
                }
                // A nested item inside a function body is not a method.
                self.walk_children(node, cfg, mods, None);
            }
            "struct_item" | "union_item" => {
                self.simple_symbol(node, "struct", cfg, mods, impl_type);
                self.walk_children(node, cfg, mods, impl_type);
            }
            "enum_item" => {
                self.simple_symbol(node, "enum", cfg, mods, impl_type);
                self.walk_children(node, cfg, mods, impl_type);
            }
            "trait_item" => {
                if let Some(name) = self.field_text(node, "name") {
                    let qual = qualify(mods, None, &name);
                    self.push_symbol(node, name.clone(), "trait", qual, cfg, None);
                    self.walk_children(node, cfg, mods, Some(&name));
                }
            }
            "type_item" => {
                self.simple_symbol(node, "type", cfg, mods, impl_type);
                self.walk_children(node, cfg, mods, impl_type);
            }
            "const_item" => {
                self.simple_symbol(node, "const", cfg, mods, impl_type);
                self.walk_children(node, cfg, mods, impl_type);
            }
            "static_item" => {
                self.simple_symbol(node, "static", cfg, mods, impl_type);
                self.walk_children(node, cfg, mods, impl_type);
            }
            "macro_definition" => {
                if let Some(name) = self.field_text(node, "name") {
                    let qual = qualify(mods, impl_type, &name);
                    self.push_symbol(node, name.clone(), "macro", qual, cfg, impl_type);
                    let mut idents = Vec::new();
                    let name_id = node.child_by_field_name("name").map(|n| n.id());
                    self.collect_idents_excluding(
                        node,
                        name_id,
                        &mut idents,
                        MACRO_DEF_IDENT_LIMIT,
                    );
                    self.facts.macro_defs.push(MacroDefFact {
                        line: Self::start_line(node),
                        name,
                        idents,
                        cfg: cfg.map(str::to_string),
                    });
                }
                // Macro bodies are token trees; tree-sitter does not parse code
                // inside them, so there is nothing else to extract here.
            }
            "mod_item" => {
                if let Some(name) = self.field_text(node, "name") {
                    let qual = qualify(mods, None, &name);
                    self.push_symbol(node, name.clone(), "mod", qual, cfg, None);
                    self.facts.mods.push(ModFact {
                        line: Self::start_line(node),
                        name: name.clone(),
                        inline: node.child_by_field_name("body").is_some(),
                        cfg: cfg.map(str::to_string),
                        path_attr: path_attr.map(str::to_string),
                    });
                    let mut inner_mods = mods.to_vec();
                    inner_mods.push(name);
                    self.walk_children(node, cfg, &inner_mods, None);
                }
            }
            "impl_item" => {
                let ty = self
                    .field_text(node, "type")
                    .map(|t| normalize_ws(&t))
                    .filter(|t| !t.is_empty());
                if let Some(ty) = ty {
                    self.walk_children(node, cfg, mods, Some(&ty));
                } else {
                    self.walk_children(node, cfg, mods, impl_type);
                }
            }
            "use_declaration" => self.record_use(node, cfg),
            "call_expression" => {
                self.record_call(node, cfg);
                self.walk_children(node, cfg, mods, impl_type);
            }
            "method_call_expression" => {
                self.record_call(node, cfg);
                self.walk_children(node, cfg, mods, impl_type);
            }
            "macro_invocation" => self.record_macro_invocation(node, cfg),
            _ => self.walk_children(node, cfg, mods, impl_type),
        }
    }

    fn field_text(&self, node: Node<'_>, field: &str) -> Option<String> {
        node.child_by_field_name(field)
            .map(|n| self.trimmed_text(n))
            .filter(|s| !s.is_empty())
    }

    fn simple_symbol(
        &mut self,
        node: Node<'_>,
        kind: &str,
        cfg: Option<&str>,
        mods: &[String],
        impl_type: Option<&str>,
    ) {
        if let Some(name) = self.field_text(node, "name") {
            let qual = qualify(mods, impl_type, &name);
            self.push_symbol(node, name, kind, qual, cfg, impl_type);
        }
    }

    fn push_symbol(
        &mut self,
        node: Node<'_>,
        name: String,
        kind: &str,
        qual: String,
        cfg: Option<&str>,
        impl_type: Option<&str>,
    ) {
        self.facts.symbols.push(SymbolFact {
            name,
            qual,
            kind: kind.to_string(),
            line: Self::start_line(node),
            end_line: Self::end_line(node),
            exported: self.has_visibility(node),
            cfg: cfg.map(str::to_string),
            impl_type: if kind == "method" {
                impl_type.map(str::to_string)
            } else {
                None
            },
        });
    }

    // ---- attributes / cfg ----------------------------------------------

    fn read_attribute(&self, item: Node<'_>) -> AttrInfo {
        let mut info = AttrInfo::default();
        let Some(attr) = self.attribute_node(item) else {
            return info;
        };
        let Some(name_node) = self.attribute_path_node(attr) else {
            return info;
        };
        let name = self.trimmed_text(name_node);
        match name.as_str() {
            "cfg" => {
                if let Some(args) = attr.child_by_field_name("arguments") {
                    let raw = self.node_text(args);
                    if let Some(inner) = strip_delims(&raw) {
                        let cond = normalize_ws(inner);
                        if !cond.is_empty() {
                            info.cfg = Some(bound(&cond, CFG_LIMIT));
                        }
                    }
                }
            }
            "cfg_attr" => {
                // `cfg_attr` applies an attribute conditionally; it does not
                // conditionally compile the item itself. Do not turn every
                // `#![cfg_attr(..., windows_subsystem=...)]` file into partial
                // conditional code.
            }
            "path" => {
                if let Some(value) = attr.child_by_field_name("value") {
                    let raw = self.trimmed_text(value);
                    if let Some(path) = parse_string_literal(&raw) {
                        let path = path.trim();
                        if !path.is_empty() {
                            info.path = Some(bound(path, RAW_LIMIT));
                        }
                    }
                }
            }
            _ => {}
        }
        info
    }

    fn attribute_node<'t>(&self, item: Node<'t>) -> Option<Node<'t>> {
        for i in 0..item.named_child_count() {
            let child = item.named_child(i as u32)?;
            if child.kind() == "attribute" {
                return Some(child);
            }
        }
        None
    }

    fn attribute_path_node<'t>(&self, attr: Node<'t>) -> Option<Node<'t>> {
        for i in 0..attr.named_child_count() {
            let child = attr.named_child(i as u32)?;
            match child.kind() {
                "identifier"
                | "scoped_identifier"
                | "metavariable"
                | "crate"
                | "self"
                | "super" => return Some(child),
                _ => {}
            }
        }
        None
    }

    // ---- use declarations ----------------------------------------------

    fn record_use(&mut self, node: Node<'_>, cfg: Option<&str>) {
        let Some(arg) = node.child_by_field_name("argument") else {
            self.mark_partial("use declaration without argument");
            return;
        };
        let arg_text = self.trimmed_text(arg);
        let line = Self::start_line(node);
        let raw = bound(self.trimmed_text(node).as_str(), RAW_LIMIT);
        let public = self.has_visibility(node);
        match parse_use_tree(&arg_text) {
            Some(leaves) if !leaves.is_empty() => {
                for leaf in leaves {
                    self.facts.imports.push(ImportFact {
                        line,
                        raw: raw.clone(),
                        path: leaf.path,
                        alias: leaf.alias,
                        public,
                        glob: leaf.glob,
                        cfg: cfg.map(str::to_string),
                    });
                }
            }
            _ => {
                // Never invent a binding for a use tree we could not parse.
                self.mark_partial(&format!("unparsed use at line {line}"));
            }
        }
    }

    // ---- calls ----------------------------------------------------------

    fn record_call(&mut self, node: Node<'_>, cfg: Option<&str>) {
        if node.kind() == "method_call_expression" {
            let receiver = node
                .child_by_field_name("receiver")
                .or_else(|| node.child_by_field_name("object"))
                .or_else(|| node.child_by_field_name("value"))
                .map(|n| self.trimmed_text(n))
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| self.trimmed_text(node));
            let name = node
                .child_by_field_name("method")
                .or_else(|| node.child_by_field_name("name"))
                .or_else(|| node.child_by_field_name("field"))
                .map(|n| self.trimmed_text(n))
                .unwrap_or_default();
            if name.is_empty() {
                return;
            }
            self.facts.calls.push(CallFact {
                line: Self::start_line(node),
                raw: bound(&self.trimmed_text(node), RAW_LIMIT),
                name,
                method: true,
                receiver: Some(bound(&receiver, RECEIVER_LIMIT)),
                cfg: cfg.map(str::to_string),
            });
            return;
        }

        let Some(function) = node.child_by_field_name("function") else {
            return;
        };
        // `card.charge::<T>()` is a `generic_function` whose inner function is
        // the real `field_expression`; normalize before classifying the call.
        let function = callee_core(function);
        let line = Self::start_line(node);

        match function.kind() {
            "field_expression" => {
                let value = function.child_by_field_name("value");
                let receiver = value
                    .map(|v| self.trimmed_text(v))
                    .filter(|s| !s.is_empty())
                    .unwrap_or_else(|| self.trimmed_text(function));
                let name = function
                    .child_by_field_name("field")
                    .map(|f| self.trimmed_text(f))
                    .filter(|s| !s.is_empty())
                    .unwrap_or_else(|| {
                        self.trimmed_text(function)
                            .rsplit('.')
                            .next()
                            .unwrap_or("")
                            .trim()
                            .to_string()
                    });
                if name.is_empty() {
                    return;
                }
                self.facts.calls.push(CallFact {
                    line,
                    raw: bound(&self.trimmed_text(function), RAW_LIMIT),
                    name,
                    method: true,
                    receiver: Some(bound(&receiver, RECEIVER_LIMIT)),
                    cfg: cfg.map(str::to_string),
                });
            }
            "method_call_expression" => {
                // Not emitted by tree-sitter-rust 0.24.2, but kept defensive for
                // grammars that model method calls as their own node.
                let receiver_node = function
                    .child_by_field_name("receiver")
                    .or_else(|| function.child_by_field_name("object"));
                let name_node = function
                    .child_by_field_name("method")
                    .or_else(|| function.child_by_field_name("name"));
                let receiver = receiver_node
                    .map(|v| self.trimmed_text(v))
                    .filter(|s| !s.is_empty())
                    .unwrap_or_else(|| self.trimmed_text(function));
                let name = name_node.map(|f| self.trimmed_text(f)).unwrap_or_default();
                if name.is_empty() {
                    return;
                }
                self.facts.calls.push(CallFact {
                    line,
                    raw: bound(&self.trimmed_text(function), RAW_LIMIT),
                    name,
                    method: true,
                    receiver: Some(bound(&receiver, RECEIVER_LIMIT)),
                    cfg: cfg.map(str::to_string),
                });
            }
            _ => {
                let text = self.trimmed_text(function);
                if text.is_empty() {
                    return;
                }
                let name = text.rsplit("::").next().unwrap_or(&text).trim().to_string();
                if name.is_empty() {
                    return;
                }
                self.facts.calls.push(CallFact {
                    line,
                    raw: bound(&text, RAW_LIMIT),
                    name,
                    method: false,
                    receiver: None,
                    cfg: cfg.map(str::to_string),
                });
            }
        }
    }

    // ---- macros / includes ---------------------------------------------

    fn record_macro_invocation(&mut self, node: Node<'_>, cfg: Option<&str>) {
        let Some(macro_node) = node.child_by_field_name("macro") else {
            return;
        };
        let macro_path = self.trimmed_text(macro_node);
        if macro_path.is_empty() {
            return;
        }
        let name = macro_path
            .rsplit("::")
            .next()
            .unwrap_or(&macro_path)
            .trim()
            .to_string();
        if name.is_empty() {
            return;
        }

        let args_node = macro_args_node(node);
        let args_text = args_node.map(|n| self.node_text(n)).unwrap_or_default();
        let dynamic = arguments_look_generated(&args_text);
        let is_include = name == "include" || name == "include_modules";
        let macro_generated = is_include || dynamic;

        let mut arg_idents = Vec::new();
        if let Some(args_node) = args_node {
            self.collect_idents(args_node, &mut arg_idents, MACRO_ARG_IDENT_LIMIT);
        }

        let line = Self::start_line(node);
        self.facts.macro_calls.push(MacroCallFact {
            line,
            name: name.clone(),
            raw: bound(&format!("{macro_path}!"), RAW_LIMIT),
            generated: macro_generated,
            arg_idents,
            cfg: cfg.map(str::to_string),
        });

        if is_include {
            let inner = strip_delims(&args_text).map(str::trim).unwrap_or("");
            let literal = parse_string_literal(inner).map(|l| bound(&l, RAW_LIMIT));
            let generated = dynamic || literal.is_none();
            self.facts.includes.push(IncludeFact {
                line,
                raw: bound(&self.trimmed_text(node), RAW_LIMIT),
                literal,
                generated,
                cfg: cfg.map(str::to_string),
            });
            if generated {
                self.facts.generated.push(GeneratedFact {
                    line,
                    reason: "include expands generated code outside the index".to_string(),
                    source: self.rel.to_string(),
                });
            }
        }
    }

    fn collect_idents(&self, node: Node<'_>, out: &mut Vec<String>, max: usize) {
        if out.len() >= max {
            return;
        }
        if node.kind() == "identifier" {
            let text = self.trimmed_text(node);
            if !text.is_empty() && !out.iter().any(|existing| existing == &text) {
                out.push(text);
            }
            return;
        }
        for i in 0..node.named_child_count() {
            if out.len() >= max {
                return;
            }
            if let Some(child) = node.named_child(i as u32) {
                self.collect_idents(child, out, max);
            }
        }
    }

    fn collect_idents_excluding(
        &self,
        node: Node<'_>,
        skip_id: Option<usize>,
        out: &mut Vec<String>,
        max: usize,
    ) {
        for i in 0..node.named_child_count() {
            if out.len() >= max {
                return;
            }
            let Some(child) = node.named_child(i as u32) else {
                continue;
            };
            if Some(child.id()) == skip_id {
                continue;
            }
            self.collect_idents(child, out, max);
        }
    }

    // ---- build-script generated output ---------------------------------

    fn build_script_fact(&mut self) {
        let file_name = self
            .rel
            .rsplit('/')
            .next()
            .unwrap_or(self.rel)
            .rsplit('\\')
            .next()
            .unwrap_or(self.rel);
        if !file_name.ends_with("build.rs") {
            return;
        }
        let text = String::from_utf8_lossy(self.bytes);
        for (idx, line) in text.lines().enumerate() {
            if line.contains("OUT_DIR") || line.contains("fs::write") {
                self.facts.generated.push(GeneratedFact {
                    line: row_to_line(idx),
                    reason: "build script writes generated files outside the index".to_string(),
                    source: self.rel.to_string(),
                });
                return;
            }
        }
    }
}

// ---- free helpers -------------------------------------------------------

fn row_to_line(row: usize) -> u32 {
    (row.saturating_add(1)).min(u32::MAX as usize) as u32
}

fn qualify(mods: &[String], impl_type: Option<&str>, name: &str) -> String {
    let mut parts: Vec<&str> = Vec::with_capacity(mods.len() + 2);
    for module in mods {
        parts.push(module.as_str());
    }
    if let Some(ty) = impl_type {
        if !ty.is_empty() {
            parts.push(ty);
        }
    }
    parts.push(name);
    parts.join("::")
}

fn combine_cfg(outer: Option<&str>, a: &[String], b: &[String]) -> Option<String> {
    let mut parts: Vec<&str> = Vec::new();
    if let Some(outer) = outer {
        let outer = outer.trim();
        if !outer.is_empty() {
            parts.push(outer);
        }
    }
    for cond in a.iter().chain(b.iter()) {
        let cond = cond.trim();
        if !cond.is_empty() && !parts.contains(&cond) {
            parts.push(cond);
        }
    }
    if parts.is_empty() {
        None
    } else {
        Some(bound(&parts.join(" && "), CFG_LIMIT))
    }
}

fn bound(text: &str, max_chars: usize) -> String {
    if text.chars().count() <= max_chars {
        text.to_string()
    } else {
        text.chars().take(max_chars).collect()
    }
}

fn normalize_ws(text: &str) -> String {
    let mut out = String::new();
    let mut last_space = false;
    for ch in text.trim().chars() {
        if ch.is_whitespace() {
            if !last_space {
                out.push(' ');
                last_space = true;
            }
        } else {
            out.push(ch);
            last_space = false;
        }
    }
    out
}

fn strip_delims(text: &str) -> Option<&str> {
    let text = text.trim();
    let close = match text.chars().next()? {
        '(' => ')',
        '[' => ']',
        '{' => '}',
        _ => return None,
    };
    if text.len() >= 2 && text.ends_with(close) {
        Some(&text[1..text.len() - 1])
    } else {
        None
    }
}

/// Parse a single Rust string literal, stripping quotes. Raw strings are
/// supported minimally (`r"..."`, `r#"..."#`, ...). Unknown escapes are kept.
fn parse_string_literal(text: &str) -> Option<String> {
    let text = text.trim();
    if let Some(rest) = text.strip_prefix('r') {
        let hashes = rest.chars().take_while(|c| *c == '#').count();
        let after_hashes = &rest[hashes..];
        let body = after_hashes.strip_prefix('"')?;
        let mut closing = String::from("\"");
        for _ in 0..hashes {
            closing.push('#');
        }
        if body.ends_with(&closing) {
            return Some(body[..body.len() - closing.len()].to_string());
        }
        return None;
    }
    if text.len() >= 2 && text.starts_with('"') && text.ends_with('"') {
        return Some(unescape_minimal(&text[1..text.len() - 1]));
    }
    None
}

fn unescape_minimal(text: &str) -> String {
    let mut out = String::new();
    let mut chars = text.chars();
    while let Some(ch) = chars.next() {
        if ch == '\\' {
            match chars.next() {
                Some('\\') => out.push('\\'),
                Some('"') => out.push('"'),
                Some(other) => {
                    out.push('\\');
                    out.push(other);
                }
                None => out.push('\\'),
            }
        } else {
            out.push(ch);
        }
    }
    out
}

fn macro_args_node<'t>(node: Node<'t>) -> Option<Node<'t>> {
    for i in 0..node.named_child_count() {
        let child = node.named_child(i as u32)?;
        if child.kind() == "token_tree" {
            return Some(child);
        }
    }
    None
}

fn arguments_look_generated(args_text: &str) -> bool {
    let flat: String = args_text.chars().filter(|c| !c.is_whitespace()).collect();
    flat.contains("env!")
        || flat.contains("OUT_DIR")
        || flat.contains("concat!")
        || flat.contains("SLINT_INCLUDE_GENERATED")
}

fn callee_core<'t>(node: Node<'t>) -> Node<'t> {
    let mut node = node;
    while node.kind() == "generic_function" {
        let Some(inner) = node.child_by_field_name("function") else {
            break;
        };
        node = inner;
    }
    node
}

fn is_ident_start(ch: char) -> bool {
    ch == '_' || ch.is_alphabetic()
}

fn is_ident_continue(ch: char) -> bool {
    ch == '_' || ch.is_alphanumeric()
}

// ---- use-tree parser ----------------------------------------------------

fn tokenize_use(text: &str) -> Option<Vec<UseTok>> {
    let chars: Vec<char> = text.chars().collect();
    let mut out = Vec::new();
    let mut i = 0usize;
    while i < chars.len() {
        let ch = chars[i];
        if ch.is_whitespace() {
            i += 1;
            continue;
        }
        if ch == '/' && i + 1 < chars.len() {
            if chars[i + 1] == '/' {
                i += 2;
                while i < chars.len() && chars[i] != '\n' {
                    i += 1;
                }
                continue;
            }
            if chars[i + 1] == '*' {
                // Rust block comments nest.
                i += 2;
                let mut depth = 1usize;
                while i < chars.len() && depth > 0 {
                    if chars[i] == '/' && i + 1 < chars.len() && chars[i + 1] == '*' {
                        depth += 1;
                        i += 2;
                    } else if chars[i] == '*' && i + 1 < chars.len() && chars[i + 1] == '/'
                    {
                        depth -= 1;
                        i += 2;
                    } else {
                        i += 1;
                    }
                }
                if depth != 0 {
                    return None;
                }
                continue;
            }
        }
        match ch {
            ':' => {
                if i + 1 < chars.len() && chars[i + 1] == ':' {
                    out.push(UseTok::Sep);
                    i += 2;
                } else {
                    return None;
                }
            }
            '{' => {
                out.push(UseTok::LBrace);
                i += 1;
            }
            '}' => {
                out.push(UseTok::RBrace);
                i += 1;
            }
            ',' => {
                out.push(UseTok::Comma);
                i += 1;
            }
            '*' => {
                out.push(UseTok::Star);
                i += 1;
            }
            _ if is_ident_start(ch) => {
                let start = i;
                // Raw identifiers: r#type. Keep the prefix in the text.
                if ch == 'r'
                    && i + 2 < chars.len()
                    && chars[i + 1] == '#'
                    && is_ident_start(chars[i + 2])
                {
                    i += 2;
                }
                if i >= chars.len() || !is_ident_start(chars[i]) {
                    return None;
                }
                while i < chars.len() && is_ident_continue(chars[i]) {
                    i += 1;
                }
                out.push(UseTok::Ident(chars[start..i].iter().collect()));
            }
            _ => return None,
        }
    }
    Some(out)
}

struct UseParser {
    toks: Vec<UseTok>,
    pos: usize,
    out: Vec<UseLeaf>,
}

impl UseParser {
    fn peek(&self) -> Option<&UseTok> {
        self.toks.get(self.pos)
    }

    fn next(&mut self) -> Option<UseTok> {
        let tok = self.toks.get(self.pos).cloned();
        if tok.is_some() {
            self.pos += 1;
        }
        tok
    }

    fn eat(&mut self, tok: UseTok) -> bool {
        if self.peek() == Some(&tok) {
            self.pos += 1;
            true
        } else {
            false
        }
    }

    fn push_leaf(&mut self, path: String, alias: Option<String>, glob: bool) {
        self.out.push(UseLeaf { path, alias, glob });
    }

    fn parse_tree(&mut self, prefix: &str) -> bool {
        if self.eat(UseTok::LBrace) {
            return self.parse_group(prefix);
        }
        if self.eat(UseTok::Star) {
            if prefix.is_empty() {
                return false;
            }
            self.push_leaf(prefix.to_string(), None, true);
            return true;
        }

        let mut path = prefix.to_string();
        loop {
            match self.peek() {
                Some(UseTok::Star) => {
                    self.pos += 1;
                    if path.is_empty() {
                        return false;
                    }
                    self.push_leaf(path, None, true);
                    return true;
                }
                Some(UseTok::LBrace) => {
                    self.pos += 1;
                    return self.parse_group(&path);
                }
                Some(UseTok::Ident(_)) => {}
                _ => return false,
            }

            let Some(UseTok::Ident(segment)) = self.next() else {
                return false;
            };
            let next_is_sep = matches!(self.peek(), Some(UseTok::Sep));

            if segment == "self" && !path.is_empty() {
                if next_is_sep {
                    path.push_str("::self");
                    self.pos += 1;
                    continue;
                }
                let alias = if self.peek() == Some(&UseTok::Ident("as".to_string())) {
                    self.pos += 1;
                    match self.next() {
                        Some(UseTok::Ident(alias)) => Some(alias),
                        _ => return false,
                    }
                } else {
                    last_segment(&path)
                };
                self.push_leaf(path, alias, false);
                return true;
            }

            if path.is_empty() {
                path = segment.clone();
            } else {
                path.push_str("::");
                path.push_str(&segment);
            }

            match self.peek() {
                Some(UseTok::Ident(keyword)) if keyword == "as" => {
                    self.pos += 1;
                    match self.next() {
                        Some(UseTok::Ident(alias)) => {
                            self.push_leaf(path, Some(alias), false);
                            return true;
                        }
                        _ => return false,
                    }
                }
                Some(UseTok::Sep) => {
                    self.pos += 1;
                }
                Some(UseTok::Comma) | Some(UseTok::RBrace) => {
                    let alias = last_segment(&path);
                    self.push_leaf(path, alias, false);
                    return true;
                }
                None => {
                    let alias = last_segment(&path);
                    self.push_leaf(path, alias, false);
                    return true;
                }
                _ => return false,
            }
        }
    }

    fn parse_group(&mut self, prefix: &str) -> bool {
        loop {
            if self.eat(UseTok::RBrace) {
                return true;
            }
            if self.eat(UseTok::Comma) {
                continue;
            }
            if !self.parse_tree(prefix) {
                return false;
            }
            match self.peek() {
                Some(UseTok::RBrace) => {
                    self.pos += 1;
                    return true;
                }
                Some(UseTok::Comma) => {
                    self.pos += 1;
                }
                _ => return false,
            }
        }
    }
}

fn last_segment(path: &str) -> Option<String> {
    path.rsplit("::").next().map(|s| s.to_string())
}

fn parse_use_tree(text: &str) -> Option<Vec<UseLeaf>> {
    let toks = tokenize_use(text)?;
    let mut parser = UseParser {
        toks,
        pos: 0,
        out: Vec::new(),
    };
    if parser.peek() == Some(&UseTok::Sep) {
        parser.pos += 1;
    }
    if !parser.parse_tree("") {
        return None;
    }
    if parser.pos != parser.toks.len() || parser.out.is_empty() {
        return None;
    }
    Some(parser.out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::ParseState;

    fn facts(source: &str) -> FileFacts {
        extract("src/lib.rs", source.as_bytes())
    }

    fn calls_named<'a>(facts: &'a FileFacts, name: &str) -> Vec<&'a CallFact> {
        facts.calls.iter().filter(|c| c.name == name).collect()
    }

    #[test]
    fn use_alias_binds_free_call() {
        let src = "\
use billing::charge_mod::charge as pay;

fn run() {
    pay(10);
}
";
        let f = facts(src);
        assert_eq!(f.parse, ParseState::Ok);
        assert_eq!(f.imports.len(), 1);
        let import = &f.imports[0];
        assert_eq!(import.path, "billing::charge_mod::charge");
        assert_eq!(import.alias.as_deref(), Some("pay"));
        assert!(!import.public);
        assert!(!import.glob);
        assert_eq!(import.line, 1);

        let call = calls_named(&f, "pay");
        assert_eq!(call.len(), 1);
        assert!(!call[0].method);
        assert_eq!(call[0].receiver, None);
        assert_eq!(call[0].line, 4);
    }

    #[test]
    fn pub_use_and_nested_use_tree_emit_leaf_imports() {
        let src = "\
pub use charge_mod::charge as charge_now;
use a::{b as c, d, self, *};
";
        let f = facts(src);
        assert_eq!(f.parse, ParseState::Ok);
        assert_eq!(f.imports.len(), 5);

        assert_eq!(f.imports[0].path, "charge_mod::charge");
        assert_eq!(f.imports[0].alias.as_deref(), Some("charge_now"));
        assert!(f.imports[0].public);
        assert!(!f.imports[0].glob);

        assert_eq!(f.imports[1].path, "a::b");
        assert_eq!(f.imports[1].alias.as_deref(), Some("c"));
        assert!(!f.imports[1].public);

        assert_eq!(f.imports[2].path, "a::d");
        assert_eq!(f.imports[2].alias.as_deref(), Some("d"));

        assert_eq!(f.imports[3].path, "a");
        assert_eq!(f.imports[3].alias.as_deref(), Some("a"));
        assert!(!f.imports[3].glob);

        assert_eq!(f.imports[4].path, "a");
        assert_eq!(f.imports[4].alias, None);
        assert!(f.imports[4].glob);
    }

    #[test]
    fn method_calls_are_distinct_from_free_calls() {
        let src = "\
struct Card;

impl Card {
    fn charge(&self) {}
}

fn run(card: Card) {
    card.charge();
    charge();
}
";
        let f = facts(src);
        assert_eq!(f.parse, ParseState::Ok);

        let methods = calls_named(&f, "charge");
        assert_eq!(methods.len(), 2);

        let method = methods
            .iter()
            .find(|c| c.method)
            .expect("method call must be marked method");
        assert_eq!(method.receiver.as_deref(), Some("card"));

        let free = methods
            .iter()
            .find(|c| !c.method)
            .expect("free call must be marked free");
        assert_eq!(free.receiver, None);

        let symbol = f
            .symbols
            .iter()
            .find(|s| s.kind == "method" && s.name == "charge")
            .expect("impl method symbol");
        assert_eq!(symbol.qual, "Card::charge");
        assert_eq!(symbol.impl_type.as_deref(), Some("Card"));
    }

    #[test]
    fn turbofish_calls_keep_method_classification() {
        let src = "\
struct Card;

impl Card {
    fn charge<T>(&self) {}
}

fn run(card: Card) {
    card.charge::<u8>();
    charge::<u8>();
}
";
        let f = facts(src);
        assert_eq!(f.parse, ParseState::Ok);
        let calls = calls_named(&f, "charge");
        assert_eq!(calls.len(), 2);

        let method = calls
            .iter()
            .find(|c| c.method)
            .expect("turbofish method call");
        assert_eq!(method.receiver.as_deref(), Some("card"));

        let free = calls
            .iter()
            .find(|c| !c.method)
            .expect("turbofish free call");
        assert_eq!(free.receiver, None);
    }

    #[test]
    fn cfg_on_function_propagates_to_calls_and_symbols() {
        let src = "\
#[cfg(feature = \"legacy\")]
fn legacy() {
    charge();
}
";
        let f = facts(src);
        assert_eq!(f.parse, ParseState::Ok);

        let symbol = f
            .symbols
            .iter()
            .find(|s| s.name == "legacy")
            .expect("legacy symbol");
        assert_eq!(
            symbol.cfg.as_deref(),
            Some("feature = \"legacy\"")
        );

        let call = calls_named(&f, "charge");
        assert_eq!(call.len(), 1);
        assert_eq!(call[0].cfg.as_deref(), Some("feature = \"legacy\""));
    }

    #[test]
    fn includes_distinguish_dynamic_and_literal_paths() {
        let src = "\
include!(concat!(env!(\"OUT_DIR\"), \"/gen.rs\"));
include!(\"x.rs\");
";
        let f = facts(src);
        assert_eq!(f.parse, ParseState::Ok);
        assert_eq!(f.includes.len(), 2);
        assert_eq!(f.macro_calls.len(), 2);

        let dynamic = &f.includes[0];
        assert!(dynamic.generated);
        assert_eq!(dynamic.literal, None);
        assert_eq!(dynamic.line, 1);
        assert!(dynamic.raw.contains("include!"));
        assert!(f.macro_calls[0].generated);
        assert!(f.macro_calls[0].arg_idents.iter().any(|i| i == "env"));
        assert_eq!(f.macro_calls[0].name, "include");

        let literal = &f.includes[1];
        assert!(!literal.generated);
        assert_eq!(literal.literal.as_deref(), Some("x.rs"));

        assert!(f.generated.iter().any(|g| {
            g.line == 1
                && g.source == "src/lib.rs"
                && g.reason.contains("generated code")
        }));
        // Only the dynamic include produces a generated fact.
        assert_eq!(f.generated.len(), 1);
    }

    #[test]
    fn malformed_rust_is_partial_and_still_extracts_structures() {
        let src = "\
fn broken( {
struct Keep { value: i32 }
";
        let f = extract("broken.rs", src.as_bytes());
        assert_eq!(f.parse, ParseState::Partial);
        assert!(f.parse_note.is_some());
        // The malformed function must not panic extraction; a later recognizable
        // item is still reported when the grammar recovers it.
        assert!(
            f.symbols.iter().any(|s| s.name == "Keep")
                || f.symbols.iter().any(|s| s.name == "broken"),
            "expected at least one recovered symbol, got {:?}",
            f.symbols
        );
    }

    #[test]
    fn crlf_and_non_ascii_do_not_shift_lines() {
        let src = "fn café() {\r\n    let s = \"é\";\r\n    charge();\r\n}\r\n";
        let f = extract("unicode.rs", src.as_bytes());
        assert_eq!(f.parse, ParseState::Ok);
        let symbol = f
            .symbols
            .iter()
            .find(|s| s.name == "café")
            .expect("non-ASCII identifier symbol");
        assert_eq!(symbol.line, 1);
        assert_eq!(symbol.end_line, 4);
        let call = calls_named(&f, "charge");
        assert_eq!(call.len(), 1);
        assert_eq!(call[0].line, 3);
    }

    #[test]
    fn nested_inline_modules_and_trait_methods_qualify_correctly() {
        let src = "\
mod charge_mod {
    pub struct Card;

    impl Card {
        pub fn charge(&self) {}
    }

    trait Pay {
        fn pay(&self);
    }
}
";
        let f = facts(src);
        assert_eq!(f.parse, ParseState::Ok);

        let module = f
            .symbols
            .iter()
            .find(|s| s.kind == "mod" && s.name == "charge_mod")
            .expect("module symbol");
        assert_eq!(module.qual, "charge_mod");

        let card = f
            .symbols
            .iter()
            .find(|s| s.kind == "struct" && s.name == "Card")
            .expect("struct symbol");
        assert_eq!(card.qual, "charge_mod::Card");
        assert!(card.exported);

        let charge = f
            .symbols
            .iter()
            .find(|s| s.name == "charge" && s.kind == "method")
            .expect("method symbol");
        assert_eq!(charge.qual, "charge_mod::Card::charge");
        assert_eq!(charge.impl_type.as_deref(), Some("Card"));
        assert!(charge.exported);

        let pay = f
            .symbols
            .iter()
            .find(|s| s.name == "pay" && s.kind == "method")
            .expect("trait method symbol");
        assert_eq!(pay.qual, "charge_mod::Pay::pay");
        assert_eq!(pay.impl_type.as_deref(), Some("Pay"));
    }

    #[test]
    fn path_attr_and_macro_definition_are_bounded_facts() {
        let src = "\
#[path = \"custom.rs\"]
mod custom;

macro_rules! make {
    ($x:expr) => {
        consume($x, value, value)
    };
}
";
        let f = facts(src);
        assert_eq!(f.parse, ParseState::Ok);

        assert_eq!(f.path_attrs.len(), 1);
        assert_eq!(f.path_attrs[0].path, "custom.rs");
        assert_eq!(f.path_attrs[0].line, 1);

        assert_eq!(f.mods.len(), 1);
        assert_eq!(f.mods[0].name, "custom");
        assert!(!f.mods[0].inline);
        assert_eq!(f.mods[0].path_attr.as_deref(), Some("custom.rs"));

        assert_eq!(f.macro_defs.len(), 1);
        assert_eq!(f.macro_defs[0].name, "make");
        // Identifiers are unique and bounded; the macro name itself is not body.
        let value_count = f.macro_defs[0]
            .idents
            .iter()
            .filter(|i| *i == "value")
            .count();
        assert_eq!(value_count, 1);
        assert!(!f.macro_defs[0].idents.iter().any(|i| i == "make"));
    }

    #[test]
    fn use_parser_handles_leading_qualifiers_and_nested_groups() {
        let src = "\
use ::std::io;
use crate::billing::{self, charge_mod::{charge as pay, *}};
use super::super::root;
use self::local::run as go;
";
        let f = facts(src);
        assert_eq!(f.parse, ParseState::Ok);
        assert_eq!(f.imports.len(), 6);

        let leaf = |path: &str, alias: Option<&str>| {
            f.imports
                .iter()
                .find(|i| i.path == path && i.alias.as_deref() == alias)
                .unwrap_or_else(|| panic!("missing import {path} alias {alias:?}"))
        };

        assert!(!leaf("std::io", Some("io")).glob);
        assert_eq!(
            leaf("crate::billing::charge_mod::charge", Some("pay")).raw,
            "use crate::billing::{self, charge_mod::{charge as pay, *}};"
        );
        assert_eq!(
            leaf("crate::billing", Some("billing")).path,
            "crate::billing"
        );
        assert!(leaf("crate::billing::charge_mod", None).glob);
        assert_eq!(leaf("super::super::root", Some("root")).path, "super::super::root");
        assert_eq!(
            leaf("self::local::run", Some("go")).path,
            "self::local::run"
        );
    }

    #[test]
    fn comments_inside_use_tree_are_ignored() {
        let src = "use a::{ // line comment\n    b, /* outer /* nested */ comment */ c };\n";
        let f = facts(src);
        assert_eq!(f.parse, ParseState::Ok);
        assert_eq!(f.imports.len(), 2);
        assert_eq!(f.imports[0].path, "a::b");
        assert_eq!(f.imports[1].path, "a::c");
    }

    #[test]
    fn build_script_records_generated_output_location() {
        let f = extract(
            "pkg/build.rs",
            b"fn main() {\n    let out = env!(\"OUT_DIR\");\n    std::fs::write(\"gen.rs\", \"\").unwrap();\n}\n",
        );
        assert_eq!(f.parse, ParseState::Ok);
        let fact = f
            .generated
            .iter()
            .find(|g| g.reason.contains("build script"))
            .expect("build script generated fact");
        assert_eq!(fact.line, 2);
        assert_eq!(fact.source, "pkg/build.rs");
    }

    #[test]
    fn malformed_single_function_is_partial_without_panic() {
        let f = extract("broken.rs", b"fn broken( {");
        assert_eq!(f.parse, ParseState::Partial);
        assert!(f.parse_note.is_some());
    }

    #[test]
    fn nested_cfg_guards_join_with_and() {
        let src = "\
#[cfg(unix)]
mod platform {
    #[cfg(feature = \"legacy\")]
    fn legacy() {
        charge();
    }
}
";
        let f = facts(src);
        assert_eq!(f.parse, ParseState::Ok);
        let call = calls_named(&f, "charge");
        assert_eq!(call.len(), 1);
        let cfg = call[0].cfg.as_deref().expect("nested cfg");
        assert!(cfg.contains("unix"), "cfg was {cfg:?}");
        assert!(cfg.contains("feature = \"legacy\""), "cfg was {cfg:?}");
        assert!(cfg.contains("&&"), "cfg was {cfg:?}");
    }
}
