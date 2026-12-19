use crate::entities::{escape_attr, escape_text};
use crate::tree::VOID;
use frits_core::dom::{Document, NodeId, NodeKind};

/// Elements whose content is markup-free: escaping their text would corrupt
/// CSS and JavaScript (`a > b`, `i < n`).
const RAW_TEXT: &[&str] = &[
    "style",
    "script",
    "xmp",
    "iframe",
    "noembed",
    "noframes",
    "plaintext",
];

/// Serialize a node and everything under it — `innerHTML` for `root`'s children
/// would be [`serialize_fragment`].
pub fn serialize(doc: &Document, root: NodeId) -> String {
    let mut out = String::new();
    write_node(doc, root, &mut out);
    out
}

/// Serialize a node's children only — what `innerHTML` returns.
pub fn serialize_fragment(doc: &Document, root: NodeId) -> String {
    let mut out = String::new();
    for child in doc.children(root) {
        write_node(doc, child, &mut out);
    }
    out
}

fn write_node(doc: &Document, id: NodeId, out: &mut String) {
    let Some(node) = doc.node(id) else { return };
    match node.kind {
        NodeKind::Document => {
            for child in doc.children(id) {
                write_node(doc, child, out);
            }
        }
        NodeKind::Text => escape_text(&node.data, out),
        NodeKind::Comment => {
            out.push_str("<!--");
            out.push_str(&node.data);
            out.push_str("-->");
        }
        NodeKind::Doctype => {
            out.push_str("<!DOCTYPE ");
            out.push_str(&node.data);
            out.push('>');
        }
        NodeKind::Element => {
            let tag = doc.atom(node.tag);
            out.push('<');
            out.push_str(tag);
            for (name, value) in &node.attrs {
                out.push(' ');
                out.push_str(doc.atom(*name));
                out.push_str("=\"");
                escape_attr(value, out);
                out.push('"');
            }
            out.push('>');
            if VOID.contains(&tag) {
                return;
            }
            if RAW_TEXT.contains(&tag) {
                out.push_str(&doc.text_content(id));
            } else {
                for child in doc.children(id) {
                    write_node(doc, child, out);
                }
            }
            out.push_str("</");
            out.push_str(tag);
            out.push('>');
        }
    }
}

#[cfg(test)]
mod tests {
    use crate::parse;
    use frits_core::dom::NodeId;

    fn body_html(src: &str) -> String {
        let r = parse(src);
        let body = r.body().expect("a body is always implied");
        crate::serialize::serialize_fragment(&r.doc, body)
    }

    #[test]
    fn round_trips_a_simple_tree() {
        assert_eq!(body_html("<p class=a>x</p>"), r#"<p class="a">x</p>"#);
        assert_eq!(
            body_html("<ul><li>one<li>two</ul>"),
            "<ul><li>one</li><li>two</li></ul>"
        );
    }

    #[test]
    fn void_elements_have_no_end_tag() {
        assert_eq!(
            body_html("<p><br><img src=x>"),
            r#"<p><br><img src="x"></p>"#
        );
    }

    #[test]
    fn text_is_escaped_but_code_is_not() {
        assert_eq!(
            body_html("<p>a &lt; b &amp; c</p>"),
            "<p>a &lt; b &amp; c</p>"
        );
        // A leading `<script>` belongs to the head, so start a body first.
        assert_eq!(
            body_html("<p>x<script>if (a < b && c) {}</script>"),
            "<p>x<script>if (a < b && c) {}</script></p>"
        );
        assert_eq!(
            body_html("<p>x<style>a > b { color: red }</style>"),
            "<p>x<style>a > b { color: red }</style></p>"
        );
    }

    #[test]
    fn comments_and_doctype_survive() {
        let r = parse("<!DOCTYPE html><p>x<!-- note -->");
        let all = crate::serialize::serialize(&r.doc, NodeId::ROOT);
        assert!(all.starts_with("<!DOCTYPE html>"), "{all}");
        assert!(all.contains("<!-- note -->"));
    }

    #[test]
    fn attributes_keep_their_order_and_quotes() {
        assert_eq!(
            body_html(r#"<a href="?q=1&amp;r=2" title='say "hi"'>x</a>"#),
            r#"<a href="?q=1&amp;r=2" title="say &quot;hi&quot;">x</a>"#
        );
    }
}
