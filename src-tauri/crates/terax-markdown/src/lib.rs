mod anchors;
mod sanitize;

use std::collections::{BTreeMap, HashMap, HashSet};
use std::fmt::Write as _;
use std::sync::OnceLock;

use pulldown_cmark::{
    Alignment, CodeBlockKind, Event, HeadingLevel, LinkType, Options, Parser, Tag, TagEnd,
};
use regex::Regex;
use serde::Serialize;

use crate::anchors::apply_heading_anchors;
use crate::sanitize::{coalesce_text, is_safe_protocol, sanitize_html};

pub(crate) const MAX_TREE_DEPTH: usize = 128;

#[derive(Debug, Clone, PartialEq, Serialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(untagged)]
pub enum HastProperty {
    Bool(bool),
    Number(i64),
    String(String),
    List(Vec<String>),
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(tag = "type", rename_all = "lowercase")]
pub enum HastNode {
    Root {
        children: Vec<HastNode>,
    },
    Element {
        #[serde(rename = "tagName")]
        tag_name: String,
        #[serde(skip_serializing_if = "BTreeMap::is_empty")]
        properties: BTreeMap<String, HastProperty>,
        #[serde(skip_serializing_if = "Vec::is_empty")]
        children: Vec<HastNode>,
    },
    Text {
        value: String,
    },
}

fn markdown_options() -> Options {
    Options::ENABLE_TABLES
        | Options::ENABLE_STRIKETHROUGH
        | Options::ENABLE_TASKLISTS
        | Options::ENABLE_FOOTNOTES
}

pub fn parse_markdown(input: &str) -> HastNode {
    let events: Vec<Event<'_>> = Parser::new_ext(input, markdown_options()).collect();
    let mut has_raw_html = false;
    let mut defined_footnotes = HashSet::new();

    for event in &events {
        match event {
            Event::Html(_) | Event::InlineHtml(_) => has_raw_html = true,
            Event::Start(Tag::FootnoteDefinition(label)) => {
                defined_footnotes.insert(label.as_ref().to_string());
            }
            _ => {}
        }
    }

    let mut root = if has_raw_html {
        let html = events_to_html(&events, &defined_footnotes);
        sanitize_html(&html)
    } else {
        events_to_hast(&events, &defined_footnotes)
    };
    linkify_hast(&mut root, 0);
    apply_heading_anchors(&mut root);
    root
}

fn heading_tag(level: HeadingLevel) -> &'static str {
    match level {
        HeadingLevel::H1 => "h1",
        HeadingLevel::H2 => "h2",
        HeadingLevel::H3 => "h3",
        HeadingLevel::H4 => "h4",
        HeadingLevel::H5 => "h5",
        HeadingLevel::H6 => "h6",
    }
}

fn alignment_name(alignment: Alignment) -> Option<&'static str> {
    match alignment {
        Alignment::Left => Some("left"),
        Alignment::Center => Some("center"),
        Alignment::Right => Some("right"),
        Alignment::None => None,
    }
}

fn code_block_language(kind: &CodeBlockKind<'_>) -> Option<String> {
    match kind {
        CodeBlockKind::Fenced(info) => info
            .split_whitespace()
            .next()
            .filter(|token| !token.is_empty())
            .map(ToString::to_string),
        CodeBlockKind::Indented => None,
    }
}

fn link_href(link_type: LinkType, dest_url: &str) -> String {
    if matches!(link_type, LinkType::Email) && !dest_url.to_ascii_lowercase().starts_with("mailto:")
    {
        format!("mailto:{dest_url}")
    } else {
        dest_url.to_string()
    }
}

enum TextSegment<'a> {
    Plain(&'a str),
    Link { display: &'a str, href: String },
}

fn autolink_regex() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r"(?i)(?:https?://[a-z0-9][^\s<>]*|www\.[a-z0-9-]+(?:\.[a-z0-9-]+)+[^\s<>]*|[a-z0-9.!#$%&'*+/=?^_`{|}~-]+@[a-z0-9-]+(?:\.[a-z0-9-]+)+)")
            .expect("valid autolink regex")
    })
}

fn contains_ascii_ci(haystack: &str, needle: &[u8]) -> bool {
    haystack
        .as_bytes()
        .windows(needle.len())
        .any(|w| w.eq_ignore_ascii_case(needle))
}

fn has_valid_http_host(url: &str) -> bool {
    let Some((_, rest)) = url.split_once("://") else {
        return true;
    };
    let host_end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    let host = &rest[..host_end];
    !host.is_empty() && host.chars().any(|c| c.is_ascii_alphanumeric())
}

fn trim_autolink_trailing(raw: &str) -> &str {
    let mut end = raw.len();
    loop {
        let slice = &raw[..end];
        let Some(last) = slice.chars().next_back() else {
            break;
        };
        let strip = matches!(last, '.' | ',' | ':' | ';' | '?' | '!' | '*' | '_' | '~')
            || (last == ')' && slice.matches(')').count() > slice.matches('(').count())
            || (last == ']' && slice.matches(']').count() > slice.matches('[').count());
        if !strip {
            break;
        }
        end -= last.len_utf8();
    }
    &raw[..end]
}

fn split_autolinks(text: &str) -> Vec<TextSegment<'_>> {
    // Skip regex work when no candidate markers exist.
    if !text.contains("://") && !contains_ascii_ci(text, b"www.") && !text.contains('@') {
        return vec![TextSegment::Plain(text)];
    }

    let mut segments = Vec::new();
    let mut cursor = 0;
    for mat in autolink_regex().find_iter(text) {
        let start = mat.start();
        if start > 0 {
            let prev = text[..start].chars().next_back();
            if prev.is_some_and(|ch| ch.is_alphanumeric() || matches!(ch, '_' | '/')) {
                continue;
            }
        }
        let trimmed = trim_autolink_trailing(mat.as_str());
        if trimmed.is_empty() {
            continue;
        }
        let lower = trimmed.to_ascii_lowercase();
        let href = if lower.starts_with("http://") || lower.starts_with("https://") {
            if !has_valid_http_host(trimmed) {
                continue;
            }
            trimmed.to_string()
        } else if lower.starts_with("www.") {
            format!("http://{trimmed}")
        } else {
            format!("mailto:{trimmed}")
        };
        if start > cursor {
            segments.push(TextSegment::Plain(&text[cursor..start]));
        }
        segments.push(TextSegment::Link {
            display: trimmed,
            href,
        });
        cursor = start + trimmed.len();
    }

    if cursor < text.len() {
        segments.push(TextSegment::Plain(&text[cursor..]));
    } else if segments.is_empty() {
        segments.push(TextSegment::Plain(text));
    }
    segments
}

fn linkify_hast(node: &mut HastNode, depth: usize) {
    if depth > MAX_TREE_DEPTH {
        return;
    }
    let children = match node {
        HastNode::Root { children } => children,
        HastNode::Element {
            tag_name, children, ..
        } => {
            if matches!(tag_name.as_str(), "a" | "code" | "pre") {
                return;
            }
            children
        }
        HastNode::Text { .. } => return,
    };

    let old_children = std::mem::take(children);
    let mut next_children = Vec::with_capacity(old_children.len());
    for mut child in old_children {
        match &child {
            HastNode::Text { value } => {
                for seg in split_autolinks(value) {
                    match seg {
                        TextSegment::Plain(plain) => {
                            if !plain.is_empty() {
                                next_children.push(HastNode::Text {
                                    value: plain.to_string(),
                                });
                            }
                        }
                        TextSegment::Link { display, href } => {
                            let mut props = BTreeMap::new();
                            if is_safe_protocol("href", &href) {
                                props.insert("href".to_string(), HastProperty::String(href));
                            }
                            next_children.push(elem(
                                "a",
                                props,
                                vec![HastNode::Text {
                                    value: display.to_string(),
                                }],
                            ));
                        }
                    }
                }
            }
            HastNode::Element { .. } | HastNode::Root { .. } => {
                linkify_hast(&mut child, depth + 1);
                next_children.push(child);
            }
        }
    }
    *children = next_children;
}

fn elem(
    tag_name: &str,
    properties: BTreeMap<String, HastProperty>,
    children: Vec<HastNode>,
) -> HastNode {
    HastNode::Element {
        tag_name: tag_name.to_string(),
        properties,
        children,
    }
}

struct ImageCapture {
    src: String,
    title: String,
    alt: String,
    depth: usize,
}

struct ContainerFrame {
    node: HastNode,
    is_table_head: bool,
    table_alignments: Vec<Alignment>,
    table_col: usize,
    is_task_list: bool,
    is_task_item: bool,
    code_lang: Option<String>,
    footnote_label: Option<String>,
}

impl ContainerFrame {
    fn element(tag: &str, properties: BTreeMap<String, HastProperty>) -> Self {
        Self {
            node: elem(tag, properties, Vec::new()),
            is_table_head: false,
            table_alignments: Vec::new(),
            table_col: 0,
            is_task_list: false,
            is_task_item: false,
            code_lang: None,
            footnote_label: None,
        }
    }

    fn push_child(&mut self, child: HastNode) {
        match &mut self.node {
            HastNode::Root { children } | HastNode::Element { children, .. } => {
                match (children.last_mut(), child) {
                    (Some(HastNode::Text { value: prev }), HastNode::Text { value: curr }) => {
                        prev.push_str(&curr);
                    }
                    (_, other) => children.push(other),
                }
            }
            HastNode::Text { .. } => {}
        }
    }
}

fn register_footnote(
    label: &str,
    order: &mut Vec<String>,
    numbers: &mut HashMap<String, usize>,
) -> usize {
    if let Some(&num) = numbers.get(label) {
        return num;
    }
    let num = numbers.len() + 1;
    numbers.insert(label.to_string(), num);
    order.push(label.to_string());
    num
}

fn top_tag_is(stack: &[ContainerFrame], expected: &str) -> bool {
    stack.last().is_some_and(
        |frame| matches!(&frame.node, HastNode::Element { tag_name, .. } if tag_name == expected),
    )
}

fn events_to_hast(events: &[Event<'_>], defined_footnotes: &HashSet<String>) -> HastNode {
    let mut stack = vec![ContainerFrame {
        node: HastNode::Root {
            children: Vec::new(),
        },
        is_table_head: false,
        table_alignments: Vec::new(),
        table_col: 0,
        is_task_list: false,
        is_task_item: false,
        code_lang: None,
        footnote_label: None,
    }];

    let mut image_capture: Option<ImageCapture> = None;
    let mut skipped_depth = 0usize;
    let mut footnote_order = Vec::new();
    let mut footnote_numbers = HashMap::new();
    let mut footnote_defs: HashMap<String, Vec<HastNode>> = HashMap::new();

    for event in events {
        if let Some(mut cap) = image_capture.take() {
            match event {
                Event::Start(Tag::Image { .. }) => {
                    cap.depth += 1;
                    image_capture = Some(cap);
                }
                Event::End(TagEnd::Image) => {
                    cap.depth -= 1;
                    if cap.depth == 0 {
                        let mut props = BTreeMap::new();
                        props.insert("alt".to_string(), HastProperty::String(cap.alt));
                        if is_safe_protocol("src", &cap.src) {
                            props.insert("src".to_string(), HastProperty::String(cap.src));
                        }
                        if !cap.title.is_empty() {
                            props.insert("title".to_string(), HastProperty::String(cap.title));
                        }
                        if let Some(top) = stack.last_mut() {
                            top.push_child(elem("img", props, Vec::new()));
                        }
                    } else {
                        image_capture = Some(cap);
                    }
                }
                Event::Text(t) | Event::Code(t) => {
                    cap.alt.push_str(t.as_ref());
                    image_capture = Some(cap);
                }
                Event::SoftBreak | Event::HardBreak => {
                    cap.alt.push(' ');
                    image_capture = Some(cap);
                }
                _ => {
                    image_capture = Some(cap);
                }
            }
            continue;
        }

        if skipped_depth > 0 {
            match event {
                Event::Start(_) => skipped_depth += 1,
                Event::End(_) => skipped_depth -= 1,
                Event::Text(t) | Event::Code(t) | Event::InlineMath(t) | Event::DisplayMath(t) => {
                    if let Some(top) = stack.last_mut() {
                        top.push_child(HastNode::Text {
                            value: t.as_ref().to_string(),
                        });
                    }
                }
                Event::SoftBreak => {
                    if let Some(top) = stack.last_mut() {
                        top.push_child(HastNode::Text {
                            value: "\n".to_string(),
                        });
                    }
                }
                _ => {}
            }
            continue;
        }

        match event {
            Event::Start(tag) => {
                if !matches!(tag, Tag::Image { .. }) && stack.len() >= MAX_TREE_DEPTH {
                    skipped_depth = 1;
                    continue;
                }
                match tag {
                    Tag::Paragraph => stack.push(ContainerFrame::element("p", BTreeMap::new())),
                    Tag::Heading { level, .. } => {
                        stack.push(ContainerFrame::element(
                            heading_tag(*level),
                            BTreeMap::new(),
                        ));
                    }
                    Tag::BlockQuote(_) => {
                        stack.push(ContainerFrame::element("blockquote", BTreeMap::new()));
                    }
                    Tag::CodeBlock(kind) => {
                        let mut frame = ContainerFrame::element("pre", BTreeMap::new());
                        frame.code_lang = code_block_language(kind);
                        stack.push(frame);
                    }
                    Tag::List(start) => {
                        let tag_name = if start.is_some() { "ol" } else { "ul" };
                        let mut props = BTreeMap::new();
                        if let Some(num) = start.filter(|&n| n != 1) {
                            if let Ok(num_i64) = i64::try_from(num) {
                                props.insert("start".to_string(), HastProperty::Number(num_i64));
                            }
                        }
                        stack.push(ContainerFrame::element(tag_name, props));
                    }
                    Tag::Item => stack.push(ContainerFrame::element("li", BTreeMap::new())),
                    Tag::FootnoteDefinition(label) => {
                        let mut frame = ContainerFrame::element("li", BTreeMap::new());
                        frame.footnote_label = Some(label.as_ref().to_string());
                        stack.push(frame);
                    }
                    Tag::Table(alignments) => {
                        let mut frame = ContainerFrame::element("table", BTreeMap::new());
                        frame.table_alignments = alignments.clone();
                        stack.push(frame);
                    }
                    Tag::TableHead => {
                        stack.push(ContainerFrame::element("thead", BTreeMap::new()));
                        let mut tr = ContainerFrame::element("tr", BTreeMap::new());
                        tr.is_table_head = true;
                        stack.push(tr);
                    }
                    Tag::TableRow => {
                        if !top_tag_is(&stack, "tbody") {
                            stack.push(ContainerFrame::element("tbody", BTreeMap::new()));
                        }
                        stack.push(ContainerFrame::element("tr", BTreeMap::new()));
                    }
                    Tag::TableCell => {
                        let mut props = BTreeMap::new();
                        let mut is_head = false;
                        let mut align = None;
                        for frame in stack.iter().rev() {
                            if frame.is_table_head {
                                is_head = true;
                            }
                            if !frame.table_alignments.is_empty() {
                                if let Some(a) =
                                    frame.table_alignments.get(frame.table_col).copied()
                                {
                                    align = alignment_name(a);
                                }
                                break;
                            }
                        }
                        for frame in stack.iter_mut().rev() {
                            if !frame.table_alignments.is_empty() {
                                frame.table_col += 1;
                                break;
                            }
                        }
                        if let Some(a) = align {
                            props.insert("align".to_string(), HastProperty::String(a.to_string()));
                        }
                        let cell_tag = if is_head { "th" } else { "td" };
                        stack.push(ContainerFrame::element(cell_tag, props));
                    }
                    Tag::Emphasis => stack.push(ContainerFrame::element("em", BTreeMap::new())),
                    Tag::Strong => stack.push(ContainerFrame::element("strong", BTreeMap::new())),
                    Tag::Strikethrough => {
                        stack.push(ContainerFrame::element("del", BTreeMap::new()))
                    }
                    Tag::Superscript => stack.push(ContainerFrame::element("sup", BTreeMap::new())),
                    Tag::Subscript => stack.push(ContainerFrame::element("sub", BTreeMap::new())),
                    Tag::Link {
                        link_type,
                        dest_url,
                        title,
                        ..
                    } => {
                        let mut props = BTreeMap::new();
                        let href = link_href(*link_type, dest_url.as_ref());
                        if is_safe_protocol("href", &href) {
                            props.insert("href".to_string(), HastProperty::String(href));
                        }
                        if !title.is_empty() {
                            props.insert(
                                "title".to_string(),
                                HastProperty::String(title.as_ref().to_string()),
                            );
                        }
                        stack.push(ContainerFrame::element("a", props));
                    }
                    Tag::Image {
                        dest_url, title, ..
                    } => {
                        image_capture = Some(ImageCapture {
                            src: dest_url.as_ref().to_string(),
                            title: title.as_ref().to_string(),
                            alt: String::new(),
                            depth: 1,
                        });
                    }
                    Tag::HtmlBlock
                    | Tag::MetadataBlock(_)
                    | Tag::DefinitionList
                    | Tag::DefinitionListTitle
                    | Tag::DefinitionListDefinition => {
                        stack.push(ContainerFrame::element("div", BTreeMap::new()));
                    }
                }
            }
            Event::End(tag_end) => match tag_end {
                TagEnd::CodeBlock => {
                    if let Some(mut pre_frame) = stack.pop() {
                        let code_children = match &mut pre_frame.node {
                            HastNode::Element { children, .. } => std::mem::take(children),
                            _ => Vec::new(),
                        };
                        let mut code_props = BTreeMap::new();
                        if let Some(lang) = pre_frame.code_lang.take() {
                            code_props.insert(
                                "className".to_string(),
                                HastProperty::List(vec![format!("language-{lang}")]),
                            );
                        }
                        let code_node = elem("code", code_props, code_children);
                        pre_frame.push_child(code_node);
                        if let Some(parent) = stack.last_mut() {
                            parent.push_child(pre_frame.node);
                        }
                    }
                }
                TagEnd::TableHead => {
                    if let Some(tr_frame) = stack.pop() {
                        if let Some(thead_frame) = stack.last_mut() {
                            thead_frame.push_child(tr_frame.node);
                        }
                    }
                    if let Some(thead_frame) = stack.pop() {
                        if let Some(table_frame) = stack.last_mut() {
                            table_frame.table_col = 0;
                            table_frame.push_child(thead_frame.node);
                        }
                    }
                }
                TagEnd::TableRow => {
                    if let Some(tr_frame) = stack.pop() {
                        if let Some(parent) = stack.last_mut() {
                            parent.push_child(tr_frame.node);
                        }
                    }
                    for frame in stack.iter_mut().rev() {
                        if !frame.table_alignments.is_empty() {
                            frame.table_col = 0;
                            break;
                        }
                    }
                }
                TagEnd::Table => {
                    if top_tag_is(&stack, "tbody") {
                        if let Some(tbody_frame) = stack.pop() {
                            if let Some(table_frame) = stack.last_mut() {
                                table_frame.push_child(tbody_frame.node);
                            }
                        }
                    }
                    if let Some(table_frame) = stack.pop() {
                        if let Some(parent) = stack.last_mut() {
                            parent.push_child(table_frame.node);
                        }
                    }
                }
                TagEnd::List(_) => {
                    if let Some(mut list_frame) = stack.pop() {
                        if list_frame.is_task_list {
                            if let HastNode::Element { properties, .. } = &mut list_frame.node {
                                properties.insert(
                                    "className".to_string(),
                                    HastProperty::List(vec!["contains-task-list".to_string()]),
                                );
                            }
                        }
                        if let Some(parent) = stack.last_mut() {
                            parent.push_child(list_frame.node);
                        }
                    }
                }
                TagEnd::Item => {
                    if let Some(mut item_frame) = stack.pop() {
                        let is_task = item_frame.is_task_item;
                        if is_task {
                            if let HastNode::Element { properties, .. } = &mut item_frame.node {
                                properties.insert(
                                    "className".to_string(),
                                    HastProperty::List(vec!["task-list-item".to_string()]),
                                );
                            }
                        }
                        if let Some(parent) = stack.last_mut() {
                            if is_task {
                                parent.is_task_list = true;
                            }
                            parent.push_child(item_frame.node);
                        }
                    }
                }
                TagEnd::FootnoteDefinition => {
                    if let Some(frame) = stack.pop() {
                        if let (Some(label), HastNode::Element { children, .. }) =
                            (frame.footnote_label, frame.node)
                        {
                            footnote_defs.insert(label, children);
                        }
                    }
                }
                TagEnd::Link => {
                    if let Some(frame) = stack.pop() {
                        if let Some(parent) = stack.last_mut() {
                            parent.push_child(frame.node);
                        }
                    }
                }
                TagEnd::MetadataBlock(_) => {
                    let _ = stack.pop();
                }
                TagEnd::Image => {}
                _ => {
                    if stack.len() > 1 {
                        if let Some(frame) = stack.pop() {
                            if let Some(parent) = stack.last_mut() {
                                parent.push_child(frame.node);
                            }
                        }
                    }
                }
            },
            Event::Text(text) => {
                if let Some(top) = stack.last_mut() {
                    top.push_child(HastNode::Text {
                        value: text.as_ref().to_string(),
                    });
                }
            }
            Event::Code(code) => {
                if let Some(top) = stack.last_mut() {
                    top.push_child(elem(
                        "code",
                        BTreeMap::new(),
                        vec![HastNode::Text {
                            value: code.as_ref().to_string(),
                        }],
                    ));
                }
            }
            Event::SoftBreak => {
                if let Some(top) = stack.last_mut() {
                    top.push_child(HastNode::Text {
                        value: "\n".to_string(),
                    });
                }
            }
            Event::HardBreak => {
                if let Some(top) = stack.last_mut() {
                    top.push_child(elem("br", BTreeMap::new(), Vec::new()));
                }
            }
            Event::Rule => {
                if let Some(top) = stack.last_mut() {
                    top.push_child(elem("hr", BTreeMap::new(), Vec::new()));
                }
            }
            Event::TaskListMarker(checked) => {
                let mut props = BTreeMap::new();
                props.insert(
                    "type".to_string(),
                    HastProperty::String("checkbox".to_string()),
                );
                props.insert("disabled".to_string(), HastProperty::Bool(true));
                if *checked {
                    props.insert("checked".to_string(), HastProperty::Bool(true));
                }
                if let Some(top) = stack.last_mut() {
                    top.push_child(elem("input", props, Vec::new()));
                    top.push_child(HastNode::Text {
                        value: " ".to_string(),
                    });
                }
                for frame in stack.iter_mut().rev() {
                    if matches!(
                        &frame.node,
                        HastNode::Element { tag_name, .. } if tag_name == "li"
                    ) {
                        frame.is_task_item = true;
                        break;
                    }
                }
            }
            Event::FootnoteReference(label) => {
                if !defined_footnotes.contains(label.as_ref()) {
                    if let Some(top) = stack.last_mut() {
                        top.push_child(HastNode::Text {
                            value: format!("[^{label}]"),
                        });
                    }
                    continue;
                }
                let num =
                    register_footnote(label.as_ref(), &mut footnote_order, &mut footnote_numbers);
                let mut a_props = BTreeMap::new();
                a_props.insert(
                    "href".to_string(),
                    HastProperty::String(format!("#fn-{label}")),
                );
                a_props.insert(
                    "id".to_string(),
                    HastProperty::String(format!("fnref-{label}")),
                );
                a_props.insert(
                    "dataFootnoteRef".to_string(),
                    HastProperty::String(String::new()),
                );
                let anchor = elem(
                    "a",
                    a_props,
                    vec![HastNode::Text {
                        value: num.to_string(),
                    }],
                );
                if let Some(top) = stack.last_mut() {
                    top.push_child(elem("sup", BTreeMap::new(), vec![anchor]));
                }
            }
            Event::InlineMath(math) | Event::DisplayMath(math) => {
                if let Some(top) = stack.last_mut() {
                    top.push_child(HastNode::Text {
                        value: math.as_ref().to_string(),
                    });
                }
            }
            Event::Html(_) | Event::InlineHtml(_) => {}
        }
    }

    let mut root = stack
        .into_iter()
        .next()
        .map(|frame| frame.node)
        .unwrap_or_else(|| HastNode::Root {
            children: Vec::new(),
        });

    if !footnote_order.is_empty() {
        let mut items = Vec::with_capacity(footnote_order.len());
        for label in footnote_order {
            let mut body = footnote_defs.remove(&label).unwrap_or_default();
            let mut backref_props = BTreeMap::new();
            backref_props.insert(
                "href".to_string(),
                HastProperty::String(format!("#fnref-{label}")),
            );
            backref_props.insert(
                "dataFootnoteBackref".to_string(),
                HastProperty::String(String::new()),
            );
            backref_props.insert(
                "className".to_string(),
                HastProperty::List(vec!["data-footnote-backref".to_string()]),
            );
            let backref = elem(
                "a",
                backref_props,
                vec![HastNode::Text {
                    value: "\u{21a9}".to_string(),
                }],
            );
            if let Some(HastNode::Element {
                tag_name, children, ..
            }) = body.last_mut()
            {
                if tag_name == "p" {
                    children.push(HastNode::Text {
                        value: " ".to_string(),
                    });
                    children.push(backref);
                } else {
                    body.push(backref);
                }
            } else {
                body.push(backref);
            }
            let mut li_props = BTreeMap::new();
            li_props.insert(
                "id".to_string(),
                HastProperty::String(format!("fn-{label}")),
            );
            items.push(elem("li", li_props, body));
        }

        let mut h2_props = BTreeMap::new();
        h2_props.insert(
            "className".to_string(),
            HastProperty::List(vec!["sr-only".to_string()]),
        );
        h2_props.insert(
            "id".to_string(),
            HastProperty::String("footnote-label".to_string()),
        );
        let heading = elem(
            "h2",
            h2_props,
            vec![HastNode::Text {
                value: "Footnotes".to_string(),
            }],
        );
        let list = elem("ol", BTreeMap::new(), items);
        let mut section_props = BTreeMap::new();
        section_props.insert("dataFootnotes".to_string(), HastProperty::Bool(true));
        section_props.insert(
            "className".to_string(),
            HastProperty::List(vec!["footnotes".to_string()]),
        );
        let section = elem("section", section_props, vec![heading, list]);
        if let HastNode::Root { children } = &mut root {
            children.push(section);
        }
    }

    if let HastNode::Root { children } = &mut root {
        coalesce_text(children);
    }
    root
}

fn push_escaped_html(out: &mut String, s: &str) {
    for ch in s.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            _ => out.push(ch),
        }
    }
}

fn events_to_html(events: &[Event<'_>], defined_footnotes: &HashSet<String>) -> String {
    let mut out = String::new();
    let mut table_alignments: Vec<Alignment> = Vec::new();
    let mut table_head = false;
    let mut tbody_open = false;
    let mut table_col = 0usize;
    let mut list_stack: Vec<&'static str> = Vec::new();
    let mut image_capture: Option<ImageCapture> = None;
    let mut in_footnote_def = false;
    let mut footnote_buf = String::new();
    let mut current_fn_label: Option<String> = None;
    let mut footnote_order = Vec::new();
    let mut footnote_numbers = HashMap::new();
    let mut footnote_html: HashMap<String, String> = HashMap::new();
    let mut skip_metadata = false;

    for event in events {
        if let Some(mut cap) = image_capture.take() {
            match event {
                Event::Start(Tag::Image { .. }) => {
                    cap.depth += 1;
                    image_capture = Some(cap);
                }
                Event::End(TagEnd::Image) => {
                    cap.depth -= 1;
                    if cap.depth == 0 {
                        let dst = if in_footnote_def {
                            &mut footnote_buf
                        } else {
                            &mut out
                        };
                        dst.push_str("<img src=\"");
                        push_escaped_html(dst, &cap.src);
                        dst.push_str("\" alt=\"");
                        push_escaped_html(dst, &cap.alt);
                        if !cap.title.is_empty() {
                            dst.push_str("\" title=\"");
                            push_escaped_html(dst, &cap.title);
                        }
                        dst.push_str("\">");
                    } else {
                        image_capture = Some(cap);
                    }
                }
                Event::Text(t) | Event::Code(t) => {
                    cap.alt.push_str(t.as_ref());
                    image_capture = Some(cap);
                }
                Event::SoftBreak | Event::HardBreak => {
                    cap.alt.push(' ');
                    image_capture = Some(cap);
                }
                _ => image_capture = Some(cap),
            }
            continue;
        }

        if skip_metadata {
            if matches!(event, Event::End(TagEnd::MetadataBlock(_))) {
                skip_metadata = false;
            }
            continue;
        }

        let buf = if in_footnote_def {
            &mut footnote_buf
        } else {
            &mut out
        };

        match event {
            Event::Start(tag) => match tag {
                Tag::Paragraph => buf.push_str("<p>"),
                Tag::Heading { level, .. } => {
                    let tag_name = heading_tag(*level);
                    let _ = write!(buf, "<{tag_name}>");
                }
                Tag::BlockQuote(_) => buf.push_str("<blockquote>"),
                Tag::CodeBlock(kind) => {
                    buf.push_str("<pre><code");
                    if let Some(lang) = code_block_language(kind) {
                        buf.push_str(" class=\"language-");
                        push_escaped_html(buf, &lang);
                        buf.push('"');
                    }
                    buf.push('>');
                }
                Tag::List(start) => match start {
                    Some(n) => {
                        list_stack.push("ol");
                        if *n == 1 {
                            buf.push_str("<ol>");
                        } else {
                            let _ = write!(buf, "<ol start=\"{n}\">");
                        }
                    }
                    None => {
                        list_stack.push("ul");
                        buf.push_str("<ul>");
                    }
                },
                Tag::Item => buf.push_str("<li>"),
                Tag::FootnoteDefinition(label) => {
                    in_footnote_def = true;
                    current_fn_label = Some(label.as_ref().to_string());
                    footnote_buf.clear();
                }
                Tag::Table(alignments) => {
                    table_alignments = alignments.clone();
                    tbody_open = false;
                    table_col = 0;
                    buf.push_str("<table>");
                }
                Tag::TableHead => {
                    table_head = true;
                    table_col = 0;
                    buf.push_str("<thead><tr>");
                }
                Tag::TableRow => {
                    if !tbody_open {
                        tbody_open = true;
                        buf.push_str("<tbody>");
                    }
                    table_col = 0;
                    buf.push_str("<tr>");
                }
                Tag::TableCell => {
                    let cell_tag = if table_head { "th" } else { "td" };
                    buf.push('<');
                    buf.push_str(cell_tag);
                    if let Some(align) = table_alignments
                        .get(table_col)
                        .copied()
                        .and_then(alignment_name)
                    {
                        let _ = write!(buf, " align=\"{align}\"");
                    }
                    buf.push('>');
                    table_col += 1;
                }
                Tag::Emphasis => buf.push_str("<em>"),
                Tag::Strong => buf.push_str("<strong>"),
                Tag::Strikethrough => buf.push_str("<del>"),
                Tag::Superscript => buf.push_str("<sup>"),
                Tag::Subscript => buf.push_str("<sub>"),
                Tag::Link {
                    link_type,
                    dest_url,
                    title,
                    ..
                } => {
                    buf.push_str("<a href=\"");
                    push_escaped_html(buf, &link_href(*link_type, dest_url.as_ref()));
                    if !title.is_empty() {
                        buf.push_str("\" title=\"");
                        push_escaped_html(buf, title.as_ref());
                    }
                    buf.push_str("\">");
                }
                Tag::Image {
                    dest_url, title, ..
                } => {
                    image_capture = Some(ImageCapture {
                        src: dest_url.as_ref().to_string(),
                        title: title.as_ref().to_string(),
                        alt: String::new(),
                        depth: 1,
                    });
                }
                Tag::MetadataBlock(_) => {
                    skip_metadata = true;
                }
                Tag::HtmlBlock
                | Tag::DefinitionList
                | Tag::DefinitionListTitle
                | Tag::DefinitionListDefinition => {}
            },
            Event::End(tag_end) => match tag_end {
                TagEnd::Paragraph => buf.push_str("</p>"),
                TagEnd::Heading(level) => {
                    let tag_name = heading_tag(*level);
                    let _ = write!(buf, "</{tag_name}>");
                }
                TagEnd::BlockQuote(_) => buf.push_str("</blockquote>"),
                TagEnd::CodeBlock => {
                    buf.push_str("</code></pre>");
                }
                TagEnd::List(_) => {
                    let tag_name = list_stack.pop().unwrap_or("ul");
                    let _ = write!(buf, "</{tag_name}>");
                }
                TagEnd::Item => buf.push_str("</li>"),
                TagEnd::FootnoteDefinition => {
                    if let Some(label) = current_fn_label.take() {
                        footnote_html.insert(label, std::mem::take(&mut footnote_buf));
                    }
                    in_footnote_def = false;
                }
                TagEnd::TableHead => {
                    table_head = false;
                    table_col = 0;
                    buf.push_str("</tr></thead>");
                }
                TagEnd::TableRow => {
                    table_col = 0;
                    buf.push_str("</tr>");
                }
                TagEnd::TableCell => {
                    buf.push_str(if table_head { "</th>" } else { "</td>" });
                }
                TagEnd::Table => {
                    if tbody_open {
                        buf.push_str("</tbody>");
                        tbody_open = false;
                    }
                    buf.push_str("</table>");
                    table_alignments.clear();
                }
                TagEnd::Emphasis => buf.push_str("</em>"),
                TagEnd::Strong => buf.push_str("</strong>"),
                TagEnd::Strikethrough => buf.push_str("</del>"),
                TagEnd::Superscript => buf.push_str("</sup>"),
                TagEnd::Subscript => buf.push_str("</sub>"),
                TagEnd::Link => {
                    buf.push_str("</a>");
                }
                TagEnd::HtmlBlock
                | TagEnd::Image
                | TagEnd::MetadataBlock(_)
                | TagEnd::DefinitionList
                | TagEnd::DefinitionListTitle
                | TagEnd::DefinitionListDefinition => {}
            },
            Event::Text(text) => {
                push_escaped_html(buf, text.as_ref());
            }
            Event::Code(code) => {
                buf.push_str("<code>");
                push_escaped_html(buf, code.as_ref());
                buf.push_str("</code>");
            }
            Event::Html(html) | Event::InlineHtml(html) => {
                buf.push_str(html.as_ref());
            }
            Event::SoftBreak => buf.push('\n'),
            Event::HardBreak => buf.push_str("<br>"),
            Event::Rule => buf.push_str("<hr>"),
            Event::TaskListMarker(checked) => {
                if *checked {
                    buf.push_str("<input type=\"checkbox\" disabled checked> ");
                } else {
                    buf.push_str("<input type=\"checkbox\" disabled> ");
                }
            }
            Event::FootnoteReference(label) => {
                if !defined_footnotes.contains(label.as_ref()) {
                    buf.push_str("[^");
                    push_escaped_html(buf, label.as_ref());
                    buf.push(']');
                    continue;
                }
                let num =
                    register_footnote(label.as_ref(), &mut footnote_order, &mut footnote_numbers);
                buf.push_str("<sup><a href=\"#fn-");
                push_escaped_html(buf, label.as_ref());
                buf.push_str("\" id=\"fnref-");
                push_escaped_html(buf, label.as_ref());
                buf.push_str("\" data-footnote-ref=\"\">");
                let _ = write!(buf, "{num}</a></sup>");
            }
            Event::InlineMath(math) | Event::DisplayMath(math) => {
                push_escaped_html(buf, math.as_ref());
            }
        }
    }

    if !footnote_order.is_empty() {
        out.push_str("<section data-footnotes class=\"footnotes\"><h2 class=\"sr-only\" id=\"footnote-label\">Footnotes</h2><ol>");
        for label in footnote_order {
            out.push_str("<li id=\"fn-");
            push_escaped_html(&mut out, &label);
            out.push_str("\">");
            if let Some(body) = footnote_html.remove(&label) {
                out.push_str(&body);
            }
            out.push_str(" <a href=\"#fnref-");
            push_escaped_html(&mut out, &label);
            out.push_str(
                "\" data-footnote-backref=\"\" class=\"data-footnote-backref\">\u{21a9}</a></li>",
            );
        }
        out.push_str("</ol></section>");
    }

    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn find_all<'a>(
        node: &'a HastNode,
        pred: &dyn Fn(&HastNode) -> bool,
        out: &mut Vec<&'a HastNode>,
    ) {
        if pred(node) {
            out.push(node);
        }
        match node {
            HastNode::Root { children } | HastNode::Element { children, .. } => {
                for child in children {
                    find_all(child, pred, out);
                }
            }
            HastNode::Text { .. } => {}
        }
    }

    fn text_content(node: &HastNode) -> String {
        let mut s = String::new();
        match node {
            HastNode::Text { value } => s.push_str(value),
            HastNode::Root { children } | HastNode::Element { children, .. } => {
                for child in children {
                    s.push_str(&text_content(child));
                }
            }
        }
        s
    }

    #[test]
    fn parses_gfm_preview_pane_fixture_and_strips_scripts() {
        let md = [
            "# Overview",
            "- [x] Finished",
            "",
            "| Gear | Qty |",
            "| --- | ---: |",
            "| Cable | 2 |",
            "",
            "~~old~~ and `inline`",
            "",
            "```js",
            "const qty = 2;",
            "```",
            "",
            "<details><summary>More</summary>Extra</details>",
            "<script>window.sideEffect = true</script>",
        ]
        .join("\n");

        let tree = parse_markdown(&md);
        let json = serde_json::to_value(&tree).expect("serialize hast");
        assert_eq!(json["type"], "root");

        let mut headings = Vec::new();
        find_all(
            &tree,
            &|n| matches!(n, HastNode::Element { tag_name, .. } if tag_name == "h1"),
            &mut headings,
        );
        assert_eq!(headings.len(), 1);
        if let HastNode::Element { properties, .. } = headings[0] {
            assert_eq!(
                properties.get("dataMarkdownHeading"),
                Some(&HastProperty::String("overview".into()))
            );
        }

        let mut checkboxes = Vec::new();
        find_all(
            &tree,
            &|n| matches!(n, HastNode::Element { tag_name, .. } if tag_name == "input"),
            &mut checkboxes,
        );
        assert_eq!(checkboxes.len(), 1);
        if let HastNode::Element { properties, .. } = checkboxes[0] {
            assert_eq!(properties.get("checked"), Some(&HastProperty::Bool(true)));
            assert_eq!(properties.get("disabled"), Some(&HastProperty::Bool(true)));
            assert_eq!(
                properties.get("type"),
                Some(&HastProperty::String("checkbox".into()))
            );
        }

        let mut right_cells = Vec::new();
        find_all(
            &tree,
            &|n| {
                matches!(n, HastNode::Element { tag_name, properties, .. }
                    if (tag_name == "th" || tag_name == "td")
                        && properties.get("align") == Some(&HastProperty::String("right".into())))
            },
            &mut right_cells,
        );
        assert_eq!(right_cells.len(), 2);

        let mut dels = Vec::new();
        find_all(
            &tree,
            &|n| matches!(n, HastNode::Element { tag_name, .. } if tag_name == "del"),
            &mut dels,
        );
        assert_eq!(text_content(dels[0]), "old");

        let mut code_fences = Vec::new();
        find_all(
            &tree,
            &|n| {
                matches!(n, HastNode::Element { tag_name, properties, .. }
                    if tag_name == "code"
                        && properties.get("className") == Some(&HastProperty::List(vec!["language-js".into()])))
            },
            &mut code_fences,
        );
        assert_eq!(code_fences.len(), 1);

        let mut summaries = Vec::new();
        find_all(
            &tree,
            &|n| matches!(n, HastNode::Element { tag_name, .. } if tag_name == "summary"),
            &mut summaries,
        );
        assert_eq!(text_content(summaries[0]), "More");

        let mut scripts = Vec::new();
        find_all(
            &tree,
            &|n| matches!(n, HastNode::Element { tag_name, .. } if tag_name == "script"),
            &mut scripts,
        );
        assert!(scripts.is_empty());
        assert!(!text_content(&tree).contains("sideEffect"));
    }

    #[test]
    fn sanitizes_dangerous_protocols_attributes_and_orphan_table_cells() {
        let md = concat!(
            "[blocked](javascript:bad())\n",
            "<a href=\"  JaVaScRiPt:alert(1)\">upper</a>\n",
            "<a href=\"data:text/html,<script>alert(1)</script>\">data-link</a>\n",
            "<img src=\"/absolute.png\" srcset=\"https://tracker.test/x 1x\" onerror=\"bad()\" width=\"120\" height=\"80\">\n",
            "<iframe src=\"https://evil.test\"></iframe>\n",
            "<td>orphan</td>\n",
        );
        let tree = parse_markdown(md);

        let mut anchors = Vec::new();
        find_all(
            &tree,
            &|n| matches!(n, HastNode::Element { tag_name, .. } if tag_name == "a"),
            &mut anchors,
        );
        assert_eq!(anchors.len(), 3);
        for a in anchors {
            if let HastNode::Element { properties, .. } = a {
                assert!(
                    !properties.contains_key("href"),
                    "expected href stripped: {properties:?}"
                );
            }
        }

        let mut imgs = Vec::new();
        find_all(
            &tree,
            &|n| matches!(n, HastNode::Element { tag_name, .. } if tag_name == "img"),
            &mut imgs,
        );
        assert_eq!(imgs.len(), 1);
        if let HastNode::Element { properties, .. } = imgs[0] {
            assert_eq!(
                properties.get("src"),
                Some(&HastProperty::String("/absolute.png".into()))
            );
            assert_eq!(properties.get("width"), Some(&HastProperty::Number(120)));
            assert_eq!(properties.get("height"), Some(&HastProperty::Number(80)));
            assert!(!properties.contains_key("srcSet"));
            assert!(!properties.contains_key("onerror"));
        }

        let mut bad_tags = Vec::new();
        find_all(
            &tree,
            &|n| matches!(n, HastNode::Element { tag_name, .. } if tag_name == "iframe" || tag_name == "td"),
            &mut bad_tags,
        );
        assert!(bad_tags.is_empty());
        assert!(text_content(&tree).contains("orphan"));
    }

    #[test]
    fn generates_duplicate_and_unicode_heading_anchors() {
        let md = "## Install\n\n## Install\n\n## Install-1\n\n### Hello, World! & ![Icon](a.png)\n\n## Tiếng Việt";
        let tree = parse_markdown(md);
        let mut slugs = Vec::new();
        find_all(
            &tree,
            &|n| matches!(n, HastNode::Element { tag_name, .. } if tag_name == "h2" || tag_name == "h3"),
            &mut slugs,
        );
        let actual: Vec<_> = slugs
            .into_iter()
            .filter_map(|n| match n {
                HastNode::Element { properties, .. } => {
                    properties.get("dataMarkdownHeading").cloned()
                }
                _ => None,
            })
            .collect();
        assert_eq!(
            actual,
            vec![
                HastProperty::String("install".into()),
                HastProperty::String("install-1".into()),
                HastProperty::String("install-1-1".into()),
                HastProperty::String("hello-world--icon".into()),
                HastProperty::String("tiếng-việt".into()),
            ]
        );
    }

    #[test]
    fn fast_and_html_paths_handle_markdown_inside_details_footnotes_and_autolinks() {
        let md = concat!(
            "<details><summary>Open</summary>\n\n**Bold** and https://example.com.\n\n</details>\n\n",
            "Note here[^1].\n\n",
            "[^1]: Footnote body.\n",
        );
        let tree = parse_markdown(md);
        let mut strongs = Vec::new();
        find_all(
            &tree,
            &|n| matches!(n, HastNode::Element { tag_name, .. } if tag_name == "strong"),
            &mut strongs,
        );
        assert_eq!(text_content(strongs[0]), "Bold");

        let mut links = Vec::new();
        find_all(
            &tree,
            &|n| {
                matches!(n, HastNode::Element { tag_name, properties, .. }
                    if tag_name == "a" && properties.get("href") == Some(&HastProperty::String("https://example.com".into())))
            },
            &mut links,
        );
        assert_eq!(links.len(), 1);

        let mut footnotes = Vec::new();
        find_all(
            &tree,
            &|n| matches!(n, HastNode::Element { tag_name, .. } if tag_name == "section"),
            &mut footnotes,
        );
        assert_eq!(footnotes.len(), 1);
    }

    #[test]
    fn empty_input_produces_empty_root() {
        assert_eq!(
            parse_markdown(""),
            HastNode::Root {
                children: Vec::new()
            }
        );
    }

    #[test]
    fn multi_row_pure_gfm_table_preserves_rows_and_trailing_content() {
        let md = "| A | B |\n| - | - |\n| 1 | 2 |\n| 3 | 4 |\n| 5 | 6 |\n\n# After";
        let tree = parse_markdown(md);
        let mut tables = Vec::new();
        find_all(
            &tree,
            &|n| matches!(n, HastNode::Element { tag_name, .. } if tag_name == "table"),
            &mut tables,
        );
        assert_eq!(tables.len(), 1);
        let mut tbodies = Vec::new();
        find_all(
            tables[0],
            &|n| matches!(n, HastNode::Element { tag_name, .. } if tag_name == "tbody"),
            &mut tbodies,
        );
        assert_eq!(tbodies.len(), 1);
        let mut rows = Vec::new();
        find_all(
            tbodies[0],
            &|n| matches!(n, HastNode::Element { tag_name, .. } if tag_name == "tr"),
            &mut rows,
        );
        assert_eq!(rows.len(), 3);

        let mut headings = Vec::new();
        find_all(
            &tree,
            &|n| matches!(n, HastNode::Element { tag_name, .. } if tag_name == "h1"),
            &mut headings,
        );
        assert_eq!(headings.len(), 1);
        assert_eq!(text_content(headings[0]), "After");
    }

    #[test]
    fn handles_spaces_in_relative_urls_and_srcset_protocol_checks() {
        let md = concat!(
            "[guide](<Other guide.md#part-2>)\n\n",
            "![diagram](<my diagram.png>)\n\n",
            "<a href=\"my docs/readme.md\">docs</a>\n\n",
            "<a href=\"java\tscript:alert(1)\">tab-xss</a>\n\n",
            "<picture><source srcset=\"javascript:alert(1) 1x\"><source srcset=\"/good.png 1x\"></picture>\n",
        );
        let tree = parse_markdown(md);

        let mut hrefs = Vec::new();
        find_all(
            &tree,
            &|n| matches!(n, HastNode::Element { tag_name, .. } if tag_name == "a"),
            &mut hrefs,
        );
        let actual_hrefs: Vec<_> = hrefs
            .into_iter()
            .map(|n| match n {
                HastNode::Element { properties, .. } => properties.get("href").cloned(),
                _ => None,
            })
            .collect();
        assert_eq!(
            actual_hrefs,
            vec![
                Some(HastProperty::String("Other guide.md#part-2".into())),
                Some(HastProperty::String("my docs/readme.md".into())),
                None,
            ]
        );

        let mut imgs = Vec::new();
        find_all(
            &tree,
            &|n| matches!(n, HastNode::Element { tag_name, .. } if tag_name == "img"),
            &mut imgs,
        );
        assert_eq!(imgs.len(), 1);
        if let HastNode::Element { properties, .. } = imgs[0] {
            assert_eq!(
                properties.get("src"),
                Some(&HastProperty::String("my diagram.png".into()))
            );
        }

        let mut sources = Vec::new();
        find_all(
            &tree,
            &|n| matches!(n, HastNode::Element { tag_name, .. } if tag_name == "source"),
            &mut sources,
        );
        assert_eq!(sources.len(), 2);
        if let HastNode::Element { properties, .. } = sources[0] {
            assert!(!properties.contains_key("srcSet"));
        }
        if let HastNode::Element { properties, .. } = sources[1] {
            assert_eq!(
                properties.get("srcSet"),
                Some(&HastProperty::String("/good.png 1x".into()))
            );
        }
    }

    #[test]
    fn deeply_nested_html_and_markdown_do_not_overflow_stack() {
        let deep_html = format!(
            "{}hidden{}\n\ntrailing ok",
            "<div>".repeat(10_000),
            "</div>".repeat(10_000)
        );
        let tree = parse_markdown(&deep_html);
        assert!(text_content(&tree).contains("trailing ok"));

        let deep_quotes = format!("{}deep", "> ".repeat(500));
        let quote_tree = parse_markdown(&deep_quotes);
        assert!(text_content(&quote_tree).contains("deep"));
    }

    #[test]
    fn escapes_undefined_footnotes_and_skips_raw_html_link_code_autolinks() {
        let md = concat!(
            "<!-- marker -->\n\n",
            "Literal [^bad<img/src=./x.png]\n\n",
            "<a href=\"https://other.com\">https://example.com</a>\n\n",
            "<code>https://in-code.test</code> and <pre>https://in-pre.test</pre>\n",
        );
        let tree = parse_markdown(md);
        let mut imgs = Vec::new();
        find_all(
            &tree,
            &|n| matches!(n, HastNode::Element { tag_name, .. } if tag_name == "img"),
            &mut imgs,
        );
        assert!(imgs.is_empty());
        let mut anchors = Vec::new();
        find_all(
            &tree,
            &|n| matches!(n, HastNode::Element { tag_name, .. } if tag_name == "a"),
            &mut anchors,
        );
        assert_eq!(anchors.len(), 1);
        if let HastNode::Element { properties, .. } = anchors[0] {
            assert_eq!(
                properties.get("href"),
                Some(&HastProperty::String("https://other.com".into()))
            );
        }
        assert!(text_content(&tree).contains("[^bad<img/src=./x.png]"));
    }

    #[test]
    fn handles_nested_images_and_complex_autolinks() {
        let md = concat!(
            "![outer ![inner](b.png) tail](a.png)\n\n",
            "Wiki https://en.wikipedia.org/wiki/Rust_(programming_language)/subpage and ",
            "arr https://example.com/path[0]/foo and ",
            "WWW.EXAMPLE.COM and nonlink http://.\n",
        );
        let tree = parse_markdown(md);
        let mut imgs = Vec::new();
        find_all(
            &tree,
            &|n| matches!(n, HastNode::Element { tag_name, .. } if tag_name == "img"),
            &mut imgs,
        );
        assert_eq!(imgs.len(), 1);
        if let HastNode::Element { properties, .. } = imgs[0] {
            assert_eq!(
                properties.get("alt"),
                Some(&HastProperty::String("outer inner tail".into()))
            );
        }

        let mut hrefs = Vec::new();
        find_all(
            &tree,
            &|n| matches!(n, HastNode::Element { tag_name, .. } if tag_name == "a"),
            &mut hrefs,
        );
        let actual: Vec<_> = hrefs
            .into_iter()
            .filter_map(|n| match n {
                HastNode::Element { properties, .. } => match properties.get("href") {
                    Some(HastProperty::String(s)) => Some(s.clone()),
                    _ => None,
                },
                _ => None,
            })
            .collect();
        assert_eq!(
            actual,
            vec![
                "https://en.wikipedia.org/wiki/Rust_(programming_language)/subpage",
                "https://example.com/path[0]/foo",
                "http://WWW.EXAMPLE.COM",
            ]
        );
        assert!(text_content(&tree).contains("http://."));
    }
}
