use std::collections::BTreeMap;

use dom_query::{Document, NodeData, NodeRef};

use crate::{HastNode, HastProperty};

const ALLOWED_TAGS: &[&str] = &[
    "a",
    "b",
    "blockquote",
    "br",
    "code",
    "dd",
    "del",
    "details",
    "div",
    "dl",
    "dt",
    "em",
    "h1",
    "h2",
    "h3",
    "h4",
    "h5",
    "h6",
    "hr",
    "i",
    "img",
    "input",
    "ins",
    "kbd",
    "li",
    "ol",
    "p",
    "picture",
    "pre",
    "q",
    "rp",
    "rt",
    "ruby",
    "s",
    "samp",
    "section",
    "source",
    "span",
    "strike",
    "strong",
    "sub",
    "summary",
    "sup",
    "table",
    "tbody",
    "td",
    "tfoot",
    "th",
    "thead",
    "tr",
    "tt",
    "ul",
    "var",
];

const GLOBAL_ATTRS: &[&str] = &[
    "abbr",
    "accept",
    "acceptCharset",
    "accessKey",
    "action",
    "align",
    "alt",
    "axis",
    "border",
    "cellPadding",
    "cellSpacing",
    "char",
    "charOff",
    "charSet",
    "checked",
    "clear",
    "colSpan",
    "color",
    "cols",
    "compact",
    "coords",
    "dateTime",
    "dir",
    "encType",
    "frame",
    "hSpace",
    "headers",
    "height",
    "hrefLang",
    "htmlFor",
    "id",
    "isMap",
    "itemProp",
    "label",
    "lang",
    "maxLength",
    "media",
    "method",
    "multiple",
    "name",
    "noHref",
    "noShade",
    "noWrap",
    "open",
    "prompt",
    "readOnly",
    "rev",
    "rowSpan",
    "rows",
    "rules",
    "scope",
    "selected",
    "shape",
    "size",
    "span",
    "start",
    "summary",
    "tabIndex",
    "title",
    "useMap",
    "vAlign",
    "value",
    "width",
];

const NUMERIC_PROPS: &[&str] = &[
    "colSpan",
    "cols",
    "hSpace",
    "height",
    "maxLength",
    "rowSpan",
    "rows",
    "size",
    "span",
    "start",
    "tabIndex",
    "width",
];

const BOOLEAN_PROPS: &[&str] = &[
    "checked",
    "compact",
    "disabled",
    "isMap",
    "itemScope",
    "multiple",
    "noHref",
    "noShade",
    "noWrap",
    "open",
    "readOnly",
    "selected",
];

const ARIA_PROPS: &[&str] = &["ariaDescribedBy", "ariaLabel", "ariaLabelledBy"];

pub fn sanitize_html(html: &str) -> HastNode {
    let doc = Document::fragment(html);
    let mut stack = Vec::new();
    let mut children = Vec::new();
    if let Some(html_el) = doc.root().first_element_child() {
        for child in html_el.children_it(false) {
            collect_sanitized(child, &mut stack, &mut children);
        }
    } else {
        for child in doc.root().children_it(false) {
            collect_sanitized(child, &mut stack, &mut children);
        }
    }
    coalesce_text(&mut children);
    HastNode::Root { children }
}

pub fn coalesce_text(nodes: &mut Vec<HastNode>) {
    let taken = std::mem::take(nodes);
    nodes.reserve(taken.len());
    for node in taken {
        match (nodes.last_mut(), node) {
            (Some(HastNode::Text { value: prev }), HastNode::Text { value: curr }) => {
                prev.push_str(&curr);
            }
            (_, other) => nodes.push(other),
        }
    }
}

fn collect_sanitized(node: NodeRef<'_>, stack: &mut Vec<String>, out: &mut Vec<HastNode>) {
    node.query(|inner| match &inner.data {
        NodeData::Text { contents } => {
            if !contents.is_empty() {
                out.push(HastNode::Text {
                    value: contents.as_ref().to_string(),
                });
            }
        }
        NodeData::Element(el) => {
            let tag = el.name.local.as_ref();
            if tag == "script" {
                return;
            }
            if stack.len() >= crate::MAX_TREE_DEPTH {
                return;
            }
            stack.push(tag.to_string());
            let mut sanitized_children = Vec::new();
            for child in node.children_it(false) {
                collect_sanitized(child, stack, &mut sanitized_children);
            }
            coalesce_text(&mut sanitized_children);
            stack.pop();

            let allowed = ALLOWED_TAGS.contains(&tag) && has_required_ancestor(tag, stack);
            if !allowed {
                out.extend(sanitized_children);
                return;
            }

            let mut properties = BTreeMap::new();
            for attr in &el.attrs {
                let raw_name = attr.name.local.as_ref();
                let prop = html_attr_to_hast(raw_name);
                if let Some(value) = sanitize_property(tag, &prop, attr.value.as_ref()) {
                    properties.insert(prop, value);
                }
            }
            if tag == "input" {
                properties.insert("disabled".to_string(), HastProperty::Bool(true));
                properties.insert(
                    "type".to_string(),
                    HastProperty::String("checkbox".to_string()),
                );
            }
            out.push(HastNode::Element {
                tag_name: tag.to_string(),
                properties,
                children: sanitized_children,
            });
        }
        NodeData::Document
        | NodeData::Fragment
        | NodeData::Doctype { .. }
        | NodeData::Comment { .. }
        | NodeData::ProcessingInstruction { .. } => {}
    });
}

fn has_required_ancestor(tag: &str, stack: &[String]) -> bool {
    if matches!(tag, "tbody" | "td" | "th" | "thead" | "tfoot" | "tr") {
        return stack.iter().any(|ancestor| ancestor == "table");
    }
    true
}

fn html_attr_to_hast(attr: &str) -> String {
    match attr {
        "accept-charset" => return "acceptCharset".to_string(),
        "accesskey" => return "accessKey".to_string(),
        "aria-describedby" => return "ariaDescribedBy".to_string(),
        "aria-label" => return "ariaLabel".to_string(),
        "aria-labelledby" => return "ariaLabelledBy".to_string(),
        "cellpadding" => return "cellPadding".to_string(),
        "cellspacing" => return "cellSpacing".to_string(),
        "charoff" => return "charOff".to_string(),
        "charset" => return "charSet".to_string(),
        "class" => return "className".to_string(),
        "colspan" => return "colSpan".to_string(),
        "datetime" => return "dateTime".to_string(),
        "enctype" => return "encType".to_string(),
        "for" => return "htmlFor".to_string(),
        "hreflang" => return "hrefLang".to_string(),
        "hspace" => return "hSpace".to_string(),
        "ismap" => return "isMap".to_string(),
        "itemprop" => return "itemProp".to_string(),
        "itemscope" => return "itemScope".to_string(),
        "itemtype" => return "itemType".to_string(),
        "longdesc" => return "longDesc".to_string(),
        "maxlength" => return "maxLength".to_string(),
        "nohref" => return "noHref".to_string(),
        "noshade" => return "noShade".to_string(),
        "nowrap" => return "noWrap".to_string(),
        "readonly" => return "readOnly".to_string(),
        "rowspan" => return "rowSpan".to_string(),
        "srcset" => return "srcSet".to_string(),
        "tabindex" => return "tabIndex".to_string(),
        "usemap" => return "useMap".to_string(),
        "valign" => return "vAlign".to_string(),
        _ => {}
    }

    if let Some(rest) = attr.strip_prefix("data-") {
        let mut out = String::with_capacity(attr.len());
        out.push_str("data");
        for part in rest.split('-') {
            if part.is_empty() {
                continue;
            }
            let mut chars = part.chars();
            if let Some(first) = chars.next() {
                for up in first.to_uppercase() {
                    out.push(up);
                }
                out.push_str(chars.as_str());
            }
        }
        return out;
    }

    attr.to_string()
}

pub fn is_safe_protocol(prop: &str, url: &str) -> bool {
    let allowed: &[&str] = match prop {
        "src" => &["http", "https", "data"],
        "href" => &["http", "https", "mailto", "tel"],
        "cite" | "longDesc" => &["http", "https"],
        _ => return true,
    };

    let trimmed = url.trim();
    if trimmed.is_empty() {
        return true;
    }

    // Reject C0 control bytes (e.g. tab/CR/LF) before delimiters so obfuscated
    // schemes like "java\tscript:" cannot slip past while allowing spaces in paths.
    if trimmed
        .bytes()
        .take_while(|&b| b != b':' && b != b'/' && b != b'?' && b != b'#')
        .any(|b| b < 0x20 || b == 0x7f)
    {
        return false;
    }

    let colon = trimmed.find(':');
    let Some(colon_idx) = colon else {
        return true;
    };
    let slash = trimmed.find('/');
    let q = trimmed.find('?');
    let hash = trimmed.find('#');
    if slash.is_some_and(|i| colon_idx > i)
        || q.is_some_and(|i| colon_idx > i)
        || hash.is_some_and(|i| colon_idx > i)
    {
        return true;
    }

    let scheme = &trimmed[..colon_idx];
    if scheme.bytes().any(|b| b <= 0x20 || b == 0x7f) {
        return false;
    }
    allowed
        .iter()
        .any(|candidate| scheme.eq_ignore_ascii_case(candidate))
}

fn sanitize_property(tag: &str, prop: &str, value: &str) -> Option<HastProperty> {
    if prop == "className" {
        let filtered = filter_class_names(tag, value);
        return if filtered.is_empty() {
            None
        } else {
            Some(HastProperty::List(filtered))
        };
    }

    if !is_attr_allowed_on_tag(tag, prop, value) {
        return None;
    }

    if prop == "srcSet" {
        let valid = value
            .split(',')
            .map(str::trim)
            .filter(|candidate| !candidate.is_empty())
            .all(|candidate| {
                candidate
                    .split_whitespace()
                    .next()
                    .is_some_and(|url| is_safe_protocol("src", url))
            });
        if !valid {
            return None;
        }
    }

    if !is_safe_protocol(prop, value) {
        return None;
    }

    if BOOLEAN_PROPS.contains(&prop) {
        return Some(HastProperty::Bool(true));
    }

    if NUMERIC_PROPS.contains(&prop) {
        if let Ok(num) = value.trim().parse::<i64>() {
            return Some(HastProperty::Number(num));
        }
    }

    Some(HastProperty::String(value.to_string()))
}

fn filter_class_names(tag: &str, raw: &str) -> Vec<String> {
    let tokens = raw.split_whitespace();
    match tag {
        "code" => tokens
            .filter(|t| t.starts_with("language-") && t.len() > "language-".len())
            .map(ToString::to_string)
            .collect(),
        "a" => tokens
            .filter(|t| *t == "data-footnote-backref")
            .map(ToString::to_string)
            .collect(),
        "h2" => tokens
            .filter(|t| *t == "sr-only")
            .map(ToString::to_string)
            .collect(),
        "li" => tokens
            .filter(|t| *t == "task-list-item")
            .map(ToString::to_string)
            .collect(),
        "ol" | "ul" => tokens
            .filter(|t| *t == "contains-task-list")
            .map(ToString::to_string)
            .collect(),
        "section" => tokens
            .filter(|t| *t == "footnotes")
            .map(ToString::to_string)
            .collect(),
        _ => Vec::new(),
    }
}

fn is_attr_allowed_on_tag(tag: &str, prop: &str, value: &str) -> bool {
    let tag_allowed = match tag {
        "a" => {
            ARIA_PROPS.contains(&prop)
                || matches!(prop, "dataFootnoteBackref" | "dataFootnoteRef" | "href")
        }
        "blockquote" | "del" | "ins" | "q" => prop == "cite",
        "div" => matches!(prop, "itemScope" | "itemType"),
        "dl" | "ol" | "summary" | "table" | "ul" => ARIA_PROPS.contains(&prop),
        "img" => ARIA_PROPS.contains(&prop) || matches!(prop, "longDesc" | "src"),
        "input" => {
            (prop == "disabled")
                || (prop == "type" && value.eq_ignore_ascii_case("checkbox"))
                || prop == "checked"
        }
        "section" => prop == "dataFootnotes",
        "source" => prop == "srcSet",
        _ => false,
    };

    if tag_allowed {
        return true;
    }

    if tag == "input" && prop == "type" {
        return false;
    }

    GLOBAL_ATTRS.contains(&prop)
}
