//! Issue #25: opt-in identity hashing. Literal containers hash their retained source text,
//! trivia (comments) can be excluded from container hashes. The default hash is the legacy
//! algorithm plus the token text an internal node owns (text no child covers).

use std::collections::HashMap;

use intentumdiff_plugin_sdk::hash::{
    is_comment_kind, structural_hash, structural_hash_with_memo, structural_hash_with_options,
    HashOptions,
};
use intentumdiff_plugin_sdk::CstNode;

fn leaf(node_type: &str, text: &str, col: u32) -> CstNode {
    CstNode {
        node_type: node_type.to_owned(),
        named: true,
        text: Some(text.to_owned()),
        start_line: 0,
        start_col: col,
        end_line: 0,
        end_col: col + text.len() as u32,
        children: Vec::new(),
    }
}

/// The issue's reproduction: a literal whose payload is only in its retained text.
fn string_literal(source: &str) -> CstNode {
    CstNode {
        node_type: "string_literal".to_owned(),
        named: true,
        text: Some(source.to_owned()),
        start_line: 0,
        start_col: 0,
        end_line: 0,
        end_col: source.len() as u32,
        children: vec![leaf("escape_sequence", "\\n", 4)],
    }
}

fn identity(node: &CstNode) -> String {
    structural_hash_with_options(node, &mut HashMap::new(), &HashOptions::IDENTITY)
}

#[test]
fn literal_payload_distinguishes_identity_hashes() {
    let foo = string_literal("\"foo\\n\"");
    let bar = string_literal("\"bar\\n\"");
    // The default hash includes the token text no child covers (`"foo` vs `"bar`), so the
    // payload no longer collides there either.
    assert_ne!(structural_hash(&foo), structural_hash(&bar));
    assert_ne!(identity(&foo), identity(&bar));
    // Deterministic.
    assert_eq!(identity(&foo), identity(&string_literal("\"foo\\n\"")));
}

#[test]
fn literal_payload_beyond_display_caps_is_identity() {
    for n in [120, 4096, 8192] {
        let old = string_literal(&format!("\"{}X\\n\"", "a".repeat(n)));
        let new = string_literal(&format!("\"{}Y\\n\"", "a".repeat(n)));
        assert_ne!(identity(&old), identity(&new), "suffix after {n} chars");
    }
}

fn container(children: Vec<CstNode>) -> CstNode {
    CstNode {
        node_type: "block".to_owned(),
        named: true,
        text: None,
        start_line: 0,
        start_col: 0,
        end_line: 0,
        end_col: 40,
        children,
    }
}

#[test]
fn trivia_predicate_excludes_comments_from_container_hashes() {
    let a = container(vec![leaf("identifier", "x", 0), leaf("comment", "# one", 2)]);
    let b = container(vec![leaf("identifier", "x", 0), leaf("comment", "# two", 2)]);
    let none = container(vec![leaf("identifier", "x", 0)]);
    assert_ne!(structural_hash(&a), structural_hash(&b), "legacy hashes comments");
    assert_eq!(identity(&a), identity(&b));
    assert_eq!(identity(&a), identity(&none));
    // Non-trivia changes still count.
    let c = container(vec![leaf("identifier", "y", 0), leaf("comment", "# one", 2)]);
    assert_ne!(identity(&a), identity(&c));
    // A comment node hashed on its own keeps its text identity.
    assert_ne!(identity(&leaf("comment", "# one", 0)), identity(&leaf("comment", "# two", 0)));

    let custom = |kind: &str| kind == "identifier";
    let opts = HashOptions { is_trivia: Some(&custom), ..HashOptions::default() };
    assert_eq!(
        structural_hash_with_options(&a, &mut HashMap::new(), &opts),
        structural_hash_with_options(&c, &mut HashMap::new(), &opts)
    );
}

#[test]
fn comment_kinds() {
    for kind in ["comment", "line_comment", "block_comment", "doc_comment", "COMMENT"] {
        assert!(is_comment_kind(kind), "{kind}");
    }
    assert!(!is_comment_kind("identifier"));
    assert!(!is_comment_kind("string"));
}

#[test]
fn default_options_are_byte_identical_to_the_legacy_hash() {
    let trees = [
        string_literal("\"foo\\n\""),
        container(vec![leaf("identifier", "x", 0), leaf("comment", "# one", 2)]),
        container(vec![string_literal("\"a\""), container(vec![leaf("n", "1", 0)])]),
        leaf("identifier", "x", 0),
    ];
    for tree in &trees {
        let legacy = structural_hash_with_memo(tree, &mut HashMap::new());
        let default =
            structural_hash_with_options(tree, &mut HashMap::new(), &HashOptions::default());
        assert_eq!(legacy, default);
        assert_eq!(legacy, structural_hash(tree));
    }
    // Frozen formulas: leaf = SHA-256(type ":" text); internal = SHA-256(type "|"
    // join("|", children)) unless the node owns token text, then SHA-256(type "+" segments
    // "|" children) with each gap around the children as byte_len ":" gap.
    let x = sha256_hex("identifier:x");
    assert_eq!(structural_hash(&leaf("identifier", "x", 0)), x);
    let escape = sha256_hex("escape_sequence:\\n");
    assert_eq!(
        structural_hash(&string_literal("\"foo\\n\"")),
        sha256_hex(&format!("string_literal+4:\"foo1:\"|{escape}"))
    );
    // A node with no text, or whose text the children cover, keeps the legacy formula.
    let one = sha256_hex("n:1");
    assert_eq!(
        structural_hash(&container(vec![leaf("n", "1", 0)])),
        sha256_hex(&format!("block|{one}"))
    );
}

/// An internal literal whose leading token text has no child: scss `integer_value` keeps
/// `1px` as text with only the `unit` child, so the digits are text no child covers.
fn integer_value(digits: &str, unit: Option<&str>) -> CstNode {
    let text = format!("{digits}{}", unit.unwrap_or(""));
    CstNode {
        node_type: "integer_value".to_owned(),
        named: true,
        text: Some(text.clone()),
        start_line: 3,
        start_col: 10,
        end_line: 3,
        end_col: 10 + text.len() as u32,
        children: unit
            .map(|u| {
                vec![CstNode {
                    start_line: 3,
                    end_line: 3,
                    ..leaf("unit", u, 10 + digits.len() as u32)
                }]
            })
            .unwrap_or_default(),
    }
}

#[test]
fn own_token_text_of_internal_nodes_is_hashed() {
    // `m(1)` -> `m(2)` (leaf) and `1px` -> `2px` (internal) must behave the same.
    assert_ne!(
        structural_hash(&integer_value("1", None)),
        structural_hash(&integer_value("2", None))
    );
    assert_ne!(
        structural_hash(&integer_value("1", Some("px"))),
        structural_hash(&integer_value("2", Some("px")))
    );
    assert_ne!(
        structural_hash(&integer_value("1", Some("px"))),
        structural_hash(&integer_value("1", Some("em")))
    );
    // Deterministic, and independent of where the node sits.
    let mut moved = integer_value("1", Some("px"));
    moved.start_line = 0;
    moved.end_line = 0;
    moved.start_col = 0;
    moved.end_col = 3;
    moved.children[0].start_line = 0;
    moved.children[0].end_line = 0;
    moved.children[0].start_col = 1;
    moved.children[0].end_col = 3;
    assert_eq!(
        structural_hash(&integer_value("1", Some("px"))),
        structural_hash(&moved)
    );
}

#[test]
fn own_token_text_keeps_its_position_among_children() {
    // `"a\nb"` vs `"ab\n"`: same children, same concatenated own text, different layout.
    let literal = |text: &str, escape_col: u32| CstNode {
        node_type: "string_literal".to_owned(),
        named: true,
        text: Some(text.to_owned()),
        start_line: 0,
        start_col: 0,
        end_line: 0,
        end_col: text.len() as u32,
        children: vec![leaf("escape_sequence", "\\n", escape_col)],
    };
    assert_ne!(
        structural_hash(&literal("\"a\\nb\"", 2)),
        structural_hash(&literal("\"ab\\n\"", 3))
    );
}

#[test]
fn layout_between_children_is_not_own_text() {
    // Adjacent strings: the only text between the children is whitespace.
    let concatenated = |gap: &str| {
        let text = format!("\"a\"{gap}\"b\"");
        let second = 3 + gap.len() as u32;
        CstNode {
            node_type: "concatenated_string".to_owned(),
            named: true,
            text: Some(text.clone()),
            start_line: 0,
            start_col: 0,
            end_line: 0,
            end_col: text.len() as u32,
            children: vec![leaf("string", "\"a\"", 0), leaf("string", "\"b\"", second)],
        }
    };
    let legacy = |node: &CstNode| {
        let children: Vec<String> = node.children.iter().map(structural_hash).collect();
        sha256_hex(&format!("{}|{}", node.node_type, children.join("|")))
    };
    let tight = concatenated(" ");
    assert_eq!(
        structural_hash(&tight),
        legacy(&tight),
        "hash unchanged from legacy"
    );
    assert_eq!(
        structural_hash(&tight),
        structural_hash(&concatenated("   "))
    );
}

#[test]
fn multiline_and_synthesised_text() {
    // Children on later lines: columns there are absolute, not relative to the node.
    let multiline = |value: &str| {
        let text = format!("<<\n{value}\n  x");
        CstNode {
            node_type: "heredoc_string".to_owned(),
            named: true,
            text: Some(text),
            start_line: 4,
            start_col: 8,
            end_line: 6,
            end_col: 3,
            children: vec![CstNode {
                start_line: 6,
                end_line: 6,
                ..leaf("x", "x", 2)
            }],
        }
    };
    assert_ne!(
        structural_hash(&multiline("one")),
        structural_hash(&multiline("two"))
    );
    // Text that is not the node's span (a parser summarised it) is hashed whole.
    let mut summary = container(vec![leaf("identifier", "x", 0)]);
    summary.text = Some("screen and (min-width: 10px)".to_owned());
    let mut other = summary.clone();
    other.text = Some("screen and (min-width: 20px)".to_owned());
    assert_ne!(structural_hash(&summary), structural_hash(&other));
}

fn sha256_hex(payload: &str) -> String {
    use sha2::{Digest, Sha256};
    hex::encode(Sha256::digest(payload.as_bytes()))
}
