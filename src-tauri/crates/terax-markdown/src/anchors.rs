use std::collections::{HashMap, HashSet};
use std::sync::OnceLock;

use regex::Regex;

use crate::{HastNode, HastProperty};

fn disallowed_anchor_chars() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"[^\p{L}\p{M}\p{N}_\s-]").expect("valid heading anchor regex"))
}

fn text_of(node: &HastNode, out: &mut String, depth: usize) {
    if depth > crate::MAX_TREE_DEPTH {
        return;
    }
    match node {
        HastNode::Text { value } => out.push_str(value),
        HastNode::Element {
            tag_name,
            properties,
            children,
        } => {
            if tag_name == "img" {
                if let Some(HastProperty::String(alt)) = properties.get("alt") {
                    out.push_str(alt);
                }
            } else {
                for child in children {
                    text_of(child, out, depth + 1);
                }
            }
        }
        HastNode::Root { children } => {
            for child in children {
                text_of(child, out, depth + 1);
            }
        }
    }
}

fn is_heading(tag_name: &str) -> bool {
    matches!(tag_name, "h1" | "h2" | "h3" | "h4" | "h5" | "h6")
}

/// Assigns GitHub-compatible `dataMarkdownHeading` slugs matching `headingAnchors.ts`.
pub fn apply_heading_anchors(root: &mut HastNode) {
    let mut used = HashSet::new();
    let mut next_suffix = HashMap::new();
    visit(root, &mut used, &mut next_suffix, 0);
}

fn visit(
    node: &mut HastNode,
    used: &mut HashSet<String>,
    next_suffix: &mut HashMap<String, usize>,
    depth: usize,
) {
    if depth > crate::MAX_TREE_DEPTH {
        return;
    }
    match node {
        HastNode::Root { children } => {
            for child in children {
                visit(child, used, next_suffix, depth + 1);
            }
        }
        HastNode::Element {
            tag_name,
            properties,
            children,
        } => {
            if is_heading(tag_name) {
                let mut raw = String::new();
                for child in children.iter() {
                    text_of(child, &mut raw, depth + 1);
                }
                let lowered = raw.trim().to_lowercase();
                let cleaned = disallowed_anchor_chars().replace_all(&lowered, "");
                let base: String = cleaned
                    .chars()
                    .map(|c| if c.is_whitespace() { '-' } else { c })
                    .collect();
                if !base.is_empty() {
                    let mut slug = base.clone();
                    let mut suffix = *next_suffix.get(&base).unwrap_or(&1);
                    while used.contains(&slug) {
                        slug = format!("{base}-{suffix}");
                        suffix += 1;
                    }
                    next_suffix.insert(base, suffix);
                    used.insert(slug.clone());
                    properties.insert(
                        "dataMarkdownHeading".to_string(),
                        HastProperty::String(slug),
                    );
                }
            }
            for child in children {
                visit(child, used, next_suffix, depth + 1);
            }
        }
        HastNode::Text { .. } => {}
    }
}
