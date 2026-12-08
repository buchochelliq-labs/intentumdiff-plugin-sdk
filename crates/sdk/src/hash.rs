//! Structural hashing — identical algorithm to the Python host so hashes are
//! consistent across the plugin boundary.
//!
//! Algorithm:
//!   leaf:     SHA-256( type + ":" + text )
//!   internal: SHA-256( type + "|" + join("|", children_hashes) )
//!   internal with own token text (see [`own_text_segments`]):
//!             SHA-256( type + "+" + segments + "|" + join("|", children_hashes) )
//!             where segments = concat( byte_len + ":" + segment ) over the k+1 gaps
//!             around a node's k children.

use std::collections::HashMap;

use sha2::{Digest, Sha256};

use crate::cst::CstNode;

/// Node type names that are commonly considered trivia across most languages.
/// Plugins may call `strip_trivia` with a subset or superset of these.
pub const COMMON_TRIVIA: &[&str] = &[
    "comment",
    "line_comment",
    "block_comment",
    "whitespace",
    "newline",
    "empty_statement",
];

/// Compute the structural hash of a `CstNode` tree.
///
/// Creates a fresh memo per call; each subtree is hashed only once.
/// For sharing a memo across multiple `convert()` calls, use
/// [`structural_hash_with_memo`] instead.
pub fn structural_hash(node: &CstNode) -> String {
    let mut memo = HashMap::new();
    structural_hash_with_memo(node, &mut memo)
}

/// Compute the structural hash of a `CstNode` subtree using a shared memo.
///
/// Pass the same `memo` through all calls to `convert()` in a single
/// `process_impl` invocation so that each node's hash is computed only once
/// (O(n) SHA-256 operations instead of O(n × depth)).
///
/// Equals [`structural_hash_with_options`] with [`HashOptions::default()`]: leaves hash their
/// text, internal nodes their children plus any token text they own themselves
/// ([`own_text_segments`]). New parsers should prefer [`HashOptions::IDENTITY`] (issue #25),
/// which hashes an internal node's whole retained text and leaves comments out.
pub fn structural_hash_with_memo(node: &CstNode, memo: &mut HashMap<usize, String>) -> String {
    structural_hash_with_options(node, memo, &HashOptions::default())
}

/// Opt-in identity rules for [`structural_hash_with_options`] (issue #25).
///
/// The default (`HashOptions::default()`) is [`structural_hash_with_memo`]: the legacy
/// algorithm, except that an internal node's own token text is hashed (so only nodes that
/// retain such text change hash).
#[derive(Clone, Copy, Default)]
pub struct HashOptions<'a> {
    /// Hash the whole retained `text` of INTERNAL nodes. The shared converter keeps the full
    /// source text of literal containers (`string_literal` with an `escape_sequence` child,
    /// …). Without this flag only the text no child covers is hashed
    /// ([`own_text_segments`]), which ignores layout-only whitespace between children. With
    /// it, an internal node that carries text hashes as
    /// `type ":" byte_len ":" text "|" join("|", children)`. Leaves are unchanged.
    pub literal_text: bool,
    /// Children whose `node_type` matches are left out of their parent's hash (e.g.
    /// comments), so a comment-only edit does not change container/root hashes. The node
    /// passed to the hash function is always hashed itself, even when it is trivia.
    pub is_trivia: Option<&'a dyn Fn(&str) -> bool>,
}

impl HashOptions<'static> {
    /// Recommended identity rules: literal payload is hashed, comments are trivia.
    pub const IDENTITY: HashOptions<'static> = HashOptions {
        literal_text: true,
        is_trivia: Some(&is_comment_kind),
    };
}

impl std::fmt::Debug for HashOptions<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("HashOptions")
            .field("literal_text", &self.literal_text)
            .field("is_trivia", &self.is_trivia.map(|_| "<fn>"))
            .finish()
    }
}

/// `true` for comment node kinds (`comment`, `line_comment`, `block_comment`,
/// `doc_comment`, …): any kind containing "comment", ASCII case-insensitively.
pub fn is_comment_kind(kind: &str) -> bool {
    kind.to_ascii_lowercase().contains("comment")
}

/// Structural hash with explicit [`HashOptions`].
///
/// The `memo` is keyed by node address, so use a separate memo per options value.
pub fn structural_hash_with_options(
    node: &CstNode,
    memo: &mut HashMap<usize, String>,
    options: &HashOptions<'_>,
) -> String {
    let key = node as *const CstNode as usize;
    if let Some(cached) = memo.get(&key) {
        return cached.clone();
    }

    let payload = if node.is_leaf() {
        format!("{}:{}", node.node_type, node.text_or_empty())
    } else {
        let child_hashes: Vec<String> = node
            .children
            .iter()
            .filter(|c| !options.is_trivia.is_some_and(|is_trivia| is_trivia(&c.node_type)))
            .map(|c| structural_hash_with_options(c, memo, options))
            .collect();
        match node.text.as_deref() {
            Some(text) if options.literal_text => format!(
                "{}:{}:{}|{}",
                node.node_type,
                text.len(),
                text,
                child_hashes.join("|")
            ),
            Some(text) => match own_text_segments(node, text) {
                Some(segments) => {
                    let mut own = String::new();
                    for segment in segments {
                        own.push_str(&segment.len().to_string());
                        own.push(':');
                        own.push_str(segment);
                    }
                    format!("{}+{}|{}", node.node_type, own, child_hashes.join("|"))
                }
                None => format!("{}|{}", node.node_type, child_hashes.join("|")),
            },
            None => format!("{}|{}", node.node_type, child_hashes.join("|")),
        }
    };

    let mut hasher = Sha256::new();
    hasher.update(payload.as_bytes());
    let result = hex::encode(hasher.finalize());
    memo.insert(key, result.clone());
    result
}

/// The token text an internal node owns: its retained `text` with every child's span cut out,
/// as the `children.len() + 1` gaps before, between and after the children. `None` when the
/// node owns no token text, so its hash keeps the children-only formula.
///
/// A literal container such as scss `integer_value` (`1px`, child `unit`) or a
/// `string_literal` with an `escape_sequence` child carries its value partly in text no child
/// covers (`1`, `"foo`); without this, `1px` and `2px` hashed the same. Trivia children's
/// spans are cut out too, whether or not they are hashed.
///
/// Rules, chosen so hashes only change where a node really has its own tokens:
/// * A node whose own text is only whitespace (layout between children, e.g. adjacent
///   strings in a `concatenated_string`) owns no token text.
/// * Otherwise every gap is kept verbatim, whitespace included: inside quotes it is content.
/// * Positions are 0-based rows and byte columns, as `ts_convert::node_to_cst` writes them.
///   When `text` is not the node's source span (it was synthesised, or children fall
///   outside it or overlap), the whole text is the node's own and forms a single segment.
pub fn own_text_segments<'a>(node: &CstNode, text: &'a str) -> Option<Vec<&'a str>> {
    let segments = gaps_between_children(node, text).unwrap_or_else(|| vec![text]);
    if segments.iter().all(|s| s.trim().is_empty()) {
        return None;
    }
    Some(segments)
}

/// Split `text` (the source span of `node`) at its children's spans. `None` when `text` does
/// not line up with the node's span or the children are not ordered, disjoint and inside it.
fn gaps_between_children<'a>(node: &CstNode, text: &'a str) -> Option<Vec<&'a str>> {
    // Byte offset of each line start within `text`, for lines start_line..=end_line.
    let mut line_starts = vec![0usize];
    line_starts.extend(text.match_indices('\n').map(|(i, _)| i + 1));
    let lines = node.end_line.checked_sub(node.start_line)? as usize;
    if line_starts.len() != lines + 1 {
        return None;
    }
    let offset = |line: u32, col: u32| -> Option<usize> {
        let row = line.checked_sub(node.start_line)? as usize;
        let base = *line_starts.get(row)?;
        let col = if row == 0 {
            col.checked_sub(node.start_col)?
        } else {
            col
        } as usize;
        Some(base + col)
    };
    if offset(node.end_line, node.end_col)? != text.len() {
        return None;
    }
    let mut segments = Vec::with_capacity(node.children.len() + 1);
    let mut cursor = 0usize;
    for child in &node.children {
        let start = offset(child.start_line, child.start_col)?;
        let end = offset(child.end_line, child.end_col)?;
        if start < cursor || end < start || end > text.len() {
            return None;
        }
        segments.push(text.get(cursor..start)?);
        // Validate the child's end lands on a char boundary too.
        text.get(start..end)?;
        cursor = end;
    }
    segments.push(text.get(cursor..)?);
    Some(segments)
}

/// Extract all nodes whose types match any entry in `error_types`.
///
/// The default error type for tree-sitter is `"ERROR"`.  Call this on the
/// root CST node to surface parse errors to the host.
pub fn extract_parse_errors<'a>(root: &'a CstNode, error_types: &[&str]) -> Vec<&'a CstNode> {
    root.walk()
        .filter(|n| error_types.contains(&n.node_type.as_str()))
        .collect()
}
