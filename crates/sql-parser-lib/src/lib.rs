//! Shared SQL semantic CST utilities for SQL plugins.
//!
//! Extracted so that both the built-in `sql-parser` and the `dbt-parser`
//! (which preprocesses Jinja2 then runs the same SQL logic) can share code
//! without duplication.

use intentumdiff_plugin_sdk::{
    cst::CstNode,
    hash::structural_hash_with_memo,
    tree::{SemanticNode, SemanticNodeBuilder},
};

/// CST node type names considered trivia for SQL.
pub const TRIVIA: &[&str] = &["comment", "line_comment", "block_comment", "whitespace"];

/// Semantic node types that are meaningful for diffing SQL.
pub const SEMANTIC_TYPES: &[&str] = &[
    // Real tree-sitter-sequel kinds (issue #16 kind drift: the previous list named a
    // different grammar's vocabulary — select_statement/column_reference/number etc. —
    // so everything inside a statement pruned and SELECT 1 vs SELECT 2 hashed
    // tree-identical, a false style-only).
    "statement",
    "select",
    "select_expression",
    "term",
    "literal",
    "field",
    "all_fields",
    "object_reference",
    "relation",
    "from",
    "where",
    "group_by",
    "order_by",
    "order_target",
    "limit",
    "insert",
    "update",
    "delete",
    "cte",
    "create_table",
    "create_view",
    "create_materialized_view",
    "create_index",
    "create_function",
    "function_declaration",
    "function_body",
    "alter_table",
    "drop_table",
    "column",
    "column_definition",
    "column_definitions",
    "invocation",
    "binary_expression",
    "between_expression",
    "case",
    "cast",
    "assignment",
    "assignment_list",
    "comment_statement",
    // Kept from the previous list for cross-dialect compatibility (tsql/plsql share this lib)
    "select_statement",
    "select_clause",
    "from_clause",
    "where_clause",
    "group_by_clause",
    "having_clause",
    "order_by_clause",
    "limit_clause",
    "join_clause",
    "insert_statement",
    "update_statement",
    "delete_statement",
    "create_table_statement",
    "alter_table_statement",
    "drop_table_statement",
    "create_view_statement",
    "create_index_statement",
    "function_definition",
    "procedure_definition",
    "with_clause",
    "common_table_expression",
    "subquery",
    "column_reference",
    "table_reference",
    "function_call",
    "identifier",
    "string",
    "number",
    "boolean",
    "null",
];

/// SQL data-type kinds (tree-sitter-sequel's `_type` rule). They fill the `type` field of
/// `column_definition`, `alter_column` and `create_domain`, and are the target of `CAST`/`::`
/// and function argument/return types. Composite kinds (`int`, `varchar`, `timestamp`, ...)
/// wrap keyword tokens plus any size/precision literals; the `keyword_*` kinds are types the
/// grammar emits as a single keyword leaf (`text`, `boolean`, `uuid`, ...). Custom types are
/// `object_reference`, already in [`SEMANTIC_TYPES`].
///
/// Without these a type edit (`a text` -> `a int`, `CREATE DOMAIN d AS text` -> `AS int`) left
/// no semantic trace and was reported as style-only.
pub const DATA_TYPES: &[&str] = &[
    "array_size_definition",
    "bigint",
    "binary",
    "bit",
    "char",
    "datetimeoffset",
    "decimal",
    "double",
    "enum",
    "float",
    "int",
    "mediumint",
    "nchar",
    "numeric",
    "nvarchar",
    "smallint",
    "time",
    "timestamp",
    "tinyint",
    "varbinary",
    "varchar",
    "keyword_bigserial",
    "keyword_boolean",
    "keyword_box2d",
    "keyword_box3d",
    "keyword_bytea",
    "keyword_date",
    "keyword_datetime",
    "keyword_datetime2",
    "keyword_geography",
    "keyword_geometry",
    "keyword_image",
    "keyword_inet",
    "keyword_interval",
    "keyword_json",
    "keyword_jsonb",
    "keyword_money",
    "keyword_name",
    "keyword_oid",
    "keyword_regclass",
    "keyword_regnamespace",
    "keyword_regproc",
    "keyword_regtype",
    "keyword_serial",
    "keyword_smalldatetime",
    "keyword_smallmoney",
    "keyword_smallserial",
    "keyword_string",
    "keyword_text",
    "keyword_timestamptz",
    "keyword_uuid",
    "keyword_xml",
];

/// Return `true` if `node_type` is a semantically meaningful SQL node type.
///
/// Covers [`SEMANTIC_TYPES`] and the data-type kinds in [`DATA_TYPES`].
pub fn is_semantic(node_type: &str) -> bool {
    SEMANTIC_TYPES.contains(&node_type) || DATA_TYPES.contains(&node_type)
}

/// Derive a short, human-readable label for a CST node.
///
/// * Leaf nodes use their text content (uppercased for SQL keywords).
/// * Composite data types use their keywords, uppercased and space-joined
///   (`timestamp with time zone` -> `TIMESTAMP WITH TIME ZONE`); size/precision literals
///   stay separate `literal` children.
/// * Other internal nodes use the first `identifier` child's text, or the node type.
pub fn label_for(node: &CstNode) -> String {
    if node.is_leaf() {
        // Only KEYWORDS normalize to uppercase; literal/identifier content must keep its
        // exact text — 'a' vs 'A' in a string literal is a real value change (issue #16).
        if node.node_type.starts_with("keyword_") {
            return node.text_or_empty().to_uppercase();
        }
        return node.text_or_empty().to_string();
    }
    if DATA_TYPES.contains(&node.node_type.as_str()) {
        let words: Vec<String> = node
            .children
            .iter()
            .filter(|c| c.is_leaf() && c.node_type.starts_with("keyword_"))
            .map(|c| c.text_or_empty().to_uppercase())
            .collect();
        if !words.is_empty() {
            return words.join(" ");
        }
    }
    for child in &node.children {
        if child.node_type == "identifier" {
            return child.text_or_empty().to_string();
        }
    }
    node.node_type.clone()
}

/// Recursively convert a `CstNode` subtree to a `SemanticNode` subtree.
///
/// Returns `None` if the node and all its descendants are non-semantic.
pub fn convert(
    node: &CstNode,
    id_prefix: &str,
    memo: &mut std::collections::HashMap<usize, String>,
) -> Option<SemanticNode> {
    let children: Vec<SemanticNode> = node
        .children
        .iter()
        .enumerate()
        .filter_map(|(i, c)| convert(c, &format!("{}.{}", id_prefix, i), memo))
        .collect();

    if !is_semantic(&node.node_type) && children.is_empty() {
        return None;
    }

    let hash = structural_hash_with_memo(node, memo);
    Some(
        SemanticNodeBuilder::new(
            id_prefix,
            &node.node_type,
            label_for(node),
            node.start_line,
            node.start_col,
            node.end_line,
            node.end_col,
            hash,
        )
        .children(children)
        .build(),
    )
}

/// Parse a CST JSON string (as passed by the host) into a `SemanticNode` tree.
///
/// Returns a JSON string conforming to the `SemanticTree` schema, or a JSON
/// object with an `"error"` key on failure.
pub fn process_impl(cst_json: &str) -> String {
    let root: CstNode = match serde_json::from_str(cst_json) {
        Ok(n) => n,
        Err(e) => return format!(r#"{{"error":"CST parse failed: {}"}}"#, e),
    };
    let mut memo: std::collections::HashMap<usize, String> = std::collections::HashMap::new();
    let sem = match convert(&root, "0", &mut memo) {
        Some(n) => n,
        None => return r#"{"error":"Empty SQL semantic tree"}"#.to_string(),
    };
    serde_json::to_string(&sem).unwrap_or_else(|e| format!(r#"{{"error":"Serialisation: {}"}}"#, e))
}

#[cfg(test)]
mod tests {
    use super::*;

    // Guards issue #16: the kind list once named a different grammar's vocabulary, so every
    // statement's interior pruned and SELECT 1 vs SELECT 2 hashed tree-identical (false
    // style-only). These pin the real tree-sitter-sequel kinds and literal-preserving labels.
    #[test]
    fn sequel_core_kinds_are_semantic() {
        for kind in ["select", "term", "literal", "field", "object_reference", "from", "where"] {
            assert!(is_semantic(kind), "real sequel kind {kind:?} must be semantic");
        }
    }

    fn leaf(node_type: &str, text: &str) -> CstNode {
        CstNode {
            node_type: node_type.to_string(),
            named: true,
            text: Some(text.to_string()),
            start_line: 0,
            start_col: 0,
            end_line: 0,
            end_col: text.len() as u32,
            children: vec![],
        }
    }

    fn node(node_type: &str, children: Vec<CstNode>) -> CstNode {
        CstNode {
            node_type: node_type.to_string(),
            named: true,
            text: None,
            start_line: 0,
            start_col: 0,
            end_line: 0,
            end_col: 0,
            children,
        }
    }

    /// The tree-sitter-sequel shape of `CREATE TABLE t (a <ty>);` (named nodes only, as
    /// the sql parser's converter emits them).
    fn create_table(ty: CstNode) -> CstNode {
        let column = node("column_definition", vec![leaf("identifier", "a"), ty]);
        node(
            "program",
            vec![node(
                "statement",
                vec![node(
                    "create_table",
                    vec![
                        leaf("keyword_create", "CREATE"),
                        leaf("keyword_table", "TABLE"),
                        node("object_reference", vec![leaf("identifier", "t")]),
                        node("column_definitions", vec![column]),
                    ],
                )],
            )],
        )
    }

    /// `CREATE DOMAIN d AS <ty>;`
    fn create_domain(ty: CstNode) -> CstNode {
        node(
            "program",
            vec![node(
                "statement",
                vec![node(
                    "create_domain",
                    vec![
                        leaf("keyword_create", "CREATE"),
                        leaf("keyword_domain", "DOMAIN"),
                        node("object_reference", vec![leaf("identifier", "d")]),
                        leaf("keyword_as", "AS"),
                        ty,
                    ],
                )],
            )],
        )
    }

    fn int() -> CstNode {
        node("int", vec![leaf("keyword_int", "int")])
    }

    fn semantic(cst: &CstNode) -> serde_json::Value {
        serde_json::from_str(&process_impl(&serde_json::to_string(cst).unwrap())).unwrap()
    }

    /// `(node_type, label)` of every node in a semantic tree, pre-order.
    fn shape(tree: &serde_json::Value, out: &mut Vec<(String, String)>) {
        out.push((
            tree["node_type"].as_str().unwrap().to_string(),
            tree["label"].as_str().unwrap().to_string(),
        ));
        for child in tree["children"].as_array().into_iter().flatten() {
            shape(child, out);
        }
    }

    fn shapes(cst: &CstNode) -> Vec<(String, String)> {
        let mut out = Vec::new();
        shape(&semantic(cst), &mut out);
        out
    }

    // A column or domain type edit (`a text` -> `a int`) must leave a semantic trace; with the
    // type kinds missing it pruned away and the diff read as style-only.
    #[test]
    fn column_and_domain_type_changes_are_semantic() {
        for wrap in [create_table, create_domain] {
            let text = shapes(&wrap(leaf("keyword_text", "text")));
            let int = shapes(&wrap(int()));
            assert!(
                text.contains(&("keyword_text".into(), "TEXT".into())),
                "{text:?}"
            );
            assert!(int.contains(&("int".into(), "INT".into())), "{int:?}");
            assert_ne!(text, int);
        }
        // Keyword case is not a type change.
        assert_eq!(
            shapes(&create_table(leaf("keyword_text", "TEXT"))),
            shapes(&create_table(leaf("keyword_text", "text")))
        );
    }

    #[test]
    fn composite_type_labels_name_the_whole_type() {
        let timestamp = |words: &[&str]| {
            node(
                "timestamp",
                words
                    .iter()
                    .map(|w| leaf(&format!("keyword_{w}"), w))
                    .collect(),
            )
        };
        assert_eq!(label_for(&timestamp(&["timestamp"])), "TIMESTAMP");
        assert_eq!(
            label_for(&timestamp(&["timestamp", "with", "time", "zone"])),
            "TIMESTAMP WITH TIME ZONE"
        );
        // Size/precision stays a separate, semantic literal child.
        let varchar = |size: &str| {
            create_table(node(
                "varchar",
                vec![leaf("keyword_varchar", "varchar"), leaf("literal", size)],
            ))
        };
        let ten = shapes(&varchar("10"));
        assert!(
            ten.contains(&("varchar".into(), "VARCHAR".into())),
            "{ten:?}"
        );
        assert!(ten.contains(&("literal".into(), "10".into())), "{ten:?}");
        assert_ne!(ten, shapes(&varchar("20")));
    }

    #[test]
    fn every_type_kind_is_semantic() {
        for kind in DATA_TYPES {
            assert!(is_semantic(kind), "{kind}");
        }
        // Grammar keywords that are not types stay out.
        for kind in ["keyword_create", "keyword_as", "keyword_with"] {
            assert!(!is_semantic(kind), "{kind}");
        }
    }

    #[test]
    fn literal_labels_keep_exact_text_keywords_uppercase() {
        let literal = CstNode {
            node_type: "literal".to_string(),
            named: true,
            text: Some("'hello'".to_string()),
            start_line: 0,
            start_col: 7,
            end_line: 0,
            end_col: 14,
            children: vec![],
        };
        assert_eq!(label_for(&literal), "'hello'", "literal content must not be case-normalized");
        let keyword = CstNode {
            node_type: "keyword_select".to_string(),
            named: true,
            text: Some("select".to_string()),
            start_line: 0,
            start_col: 0,
            end_line: 0,
            end_col: 6,
            children: vec![],
        };
        assert_eq!(label_for(&keyword), "SELECT");
    }
}
