//! Conservative extraction of argv from non-executed shell source.

use rable::ast::{Node, NodeKind};

/// Return argv only when `source` is one static, single-line simple command.
pub fn static_simple_words(source: &str) -> Option<Vec<String>> {
    if source.contains(['\n', '\r']) || !quotes_are_complete(source) {
        return None;
    }
    let nodes = rable::parse(source, false).ok()?;
    let [node] = nodes.as_slice() else {
        return None;
    };
    let NodeKind::Command {
        assignments,
        words,
        redirects,
    } = &node.kind
    else {
        return None;
    };
    if !assignments.is_empty() || !redirects.is_empty() {
        return None;
    }

    let argv: Vec<String> = words.iter().map(static_word_value).collect::<Option<_>>()?;
    if argv.is_empty() || is_shell_launcher(&argv[0]) {
        None
    } else {
        Some(argv)
    }
}

/// Whether the shell source can be classified by the parser.
pub fn is_parseable(source: &str) -> bool {
    rable::parse(source, false).is_ok()
}

fn static_word_value(word: &Node) -> Option<String> {
    let NodeKind::Word { value, parts, .. } = &word.kind else {
        return None;
    };
    if !parts
        .iter()
        .all(|part| matches!(part.kind, NodeKind::WordLiteral { .. }))
    {
        return None;
    }

    if let Some(inner) = value.strip_prefix('\'').and_then(|v| v.strip_suffix('\'')) {
        return (!inner.contains('\'')).then(|| inner.to_string());
    }
    if let Some(inner) = value.strip_prefix('"').and_then(|v| v.strip_suffix('"')) {
        return (!inner.contains(['"', '\\'])).then(|| inner.to_string());
    }
    if value.contains(['\'', '"', '\\', '*', '?', '[', ']']) || value.starts_with('~') {
        return None;
    }
    Some(value.clone())
}

fn quotes_are_complete(source: &str) -> bool {
    let mut quote = None;
    let mut escaped = false;
    for ch in source.chars() {
        if escaped {
            escaped = false;
            continue;
        }
        match (quote, ch) {
            (Some('\''), '\'') | (Some('"'), '"') => quote = None,
            (None, '\'' | '"') => quote = Some(ch),
            (None | Some('"'), '\\') => escaped = true,
            _ => {}
        }
    }
    quote.is_none() && !escaped
}

fn is_shell_launcher(command: &str) -> bool {
    matches!(
        crate::config::extract_basename(command),
        "sh" | "bash" | "dash" | "zsh" | "ksh" | "fish"
    )
}
