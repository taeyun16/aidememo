//! `aidememo graph` — emit the entity graph as Mermaid or Graphviz DOT.
//!
//! Default scope: traverse from `--from <ENTITY>` up to `--depth N` (default 2).
//! If `--from` is omitted, dumps the entire graph (capped by `--limit`).

use aidememo_core::{AideMemo, AideMemoError, Config, ListOpts, TraverseDirection, TraverseOpts};
use bpaf::*;
use std::collections::HashSet;
use std::path::Path;

use crate::cmd::Command;

#[derive(Debug, Clone, Bpaf)]
pub struct GraphSub {
    /// Output format: mermaid (default) | dot
    #[bpaf(long("format"), short('f'), argument("FORMAT"))]
    pub format: Option<String>,
    /// Start from this entity; omit to dump the whole graph
    #[bpaf(long("from"), argument("ENTITY"))]
    pub from: Option<String>,
    /// Traverse depth when --from is given (default 2)
    #[bpaf(long("depth"), short('d'), argument("DEPTH"))]
    pub depth: Option<u32>,
    /// Max entities when --from is omitted (default 100)
    #[bpaf(long("limit"), short('l'), argument("LIMIT"))]
    pub limit: Option<usize>,
    /// Restrict nodes and edges to this source namespace
    #[bpaf(long("source-id"), argument("SOURCE_ID"))]
    pub source_id: Option<String>,
}

pub fn graph_command() -> impl Parser<Command> {
    graph_sub()
        .map(Command::Graph)
        .to_options()
        .command("graph")
        .help("Render the entity graph as Mermaid or DOT")
}

#[derive(Clone, Copy)]
enum Format {
    Mermaid,
    Dot,
}

pub fn run_graph(
    store_path: &Path,
    config: Config,
    sub: GraphSub,
) -> Result<String, AideMemoError> {
    let format = match sub.format.as_deref() {
        Some("dot") | Some("DOT") | Some("graphviz") => Format::Dot,
        _ => Format::Mermaid,
    };

    let wiki = AideMemo::open(store_path, config)?;
    let mut acc = GraphAccumulator::default();

    if let Some(start) = sub.from {
        collect_from_entity(
            &wiki,
            &start,
            sub.depth.unwrap_or(2),
            sub.source_id.as_deref(),
            &mut acc,
        )?;
    } else {
        collect_full_graph(
            &wiki,
            sub.limit.unwrap_or(100),
            sub.source_id.as_deref(),
            &mut acc,
        )?;
    }

    Ok(match format {
        Format::Mermaid => render_mermaid(&acc.nodes, &acc.edges),
        Format::Dot => render_dot(&acc.nodes, &acc.edges),
    })
}

#[derive(Default)]
struct GraphAccumulator {
    nodes: Vec<(String, String)>,
    node_keys: HashSet<String>,
    edges: Vec<(String, String, String)>,
    edge_keys: HashSet<String>,
}

impl GraphAccumulator {
    fn push_node(&mut self, name: &str, ty: &str) {
        if self.node_keys.insert(name.to_string()) {
            self.nodes.push((name.to_string(), ty.to_string()));
        }
    }

    fn push_edge(&mut self, from: String, to: String, rel: String) {
        let key = format!("{from}->{rel}->{to}");
        if !from.is_empty() && !to.is_empty() && self.edge_keys.insert(key) {
            self.edges.push((from, to, rel));
        }
    }
}

fn collect_from_entity(
    wiki: &AideMemo,
    start: &str,
    depth: u32,
    source_id: Option<&str>,
    acc: &mut GraphAccumulator,
) -> Result<(), AideMemoError> {
    let result = wiki.traverse_scoped(
        start,
        TraverseOpts {
            depth,
            relation_types: None,
            direction: TraverseDirection::Both,
        },
        source_id,
    )?;
    for e in &result.entities {
        acc.push_node(&e.name, &e.entity_type.to_string());
    }
    for r in &result.relations {
        let from_name = wiki
            .entity_get_by_id_scoped(r.source_id, source_id)
            .map(|e| e.name)
            .unwrap_or_default();
        let to_name = wiki
            .entity_get_by_id_scoped(r.target_id, source_id)
            .map(|e| e.name)
            .unwrap_or_default();
        acc.push_edge(from_name, to_name, r.relation_type.to_string());
    }
    Ok(())
}

fn collect_full_graph(
    wiki: &AideMemo,
    limit: usize,
    source_id: Option<&str>,
    acc: &mut GraphAccumulator,
) -> Result<(), AideMemoError> {
    let entities = wiki.entity_list_scoped(
        ListOpts {
            entity_type: None,
            min_facts: None,
            limit: Some(limit),
            sort_by: Default::default(),
            offset: 0,
        },
        source_id,
    )?;
    for e in &entities {
        acc.push_node(&e.name, &e.entity_type.to_string());
        for r in wiki.relations_get_scoped(&e.name, TraverseDirection::Forward, source_id)? {
            let target_name = wiki
                .entity_get_by_id_scoped(r.target_id, source_id)
                .map(|t| t.name)
                .unwrap_or_default();
            acc.push_edge(e.name.clone(), target_name, r.relation_type.to_string());
        }
    }
    Ok(())
}

fn safe_id(name: &str) -> String {
    let mut out = String::with_capacity(name.len());
    for ch in name.chars() {
        if ch.is_alphanumeric() || ch == '_' {
            out.push(ch);
        } else {
            out.push('_');
        }
    }
    if out.chars().next().is_none_or(|c| c.is_ascii_digit()) {
        out.insert(0, 'n');
    }
    out
}

fn render_mermaid(nodes: &[(String, String)], edges: &[(String, String, String)]) -> String {
    let mut out = String::from("graph LR\n");
    for (name, ty) in nodes {
        let id = safe_id(name);
        out.push_str(&format!("    {id}[\"{name}<br/><i>{ty}</i>\"]\n"));
    }
    for (from, to, rel) in edges {
        out.push_str(&format!(
            "    {} -->|{}| {}\n",
            safe_id(from),
            rel,
            safe_id(to)
        ));
    }
    out
}

fn render_dot(nodes: &[(String, String)], edges: &[(String, String, String)]) -> String {
    let mut out =
        String::from("digraph aidememo {\n  rankdir=LR;\n  node [shape=box, style=rounded];\n");
    for (name, ty) in nodes {
        out.push_str(&format!(
            "  {} [label=\"{}\\n[{}]\"];\n",
            safe_id(name),
            name,
            ty
        ));
    }
    for (from, to, rel) in edges {
        out.push_str(&format!(
            "  {} -> {} [label=\"{}\"];\n",
            safe_id(from),
            safe_id(to),
            rel
        ));
    }
    out.push_str("}\n");
    out
}
