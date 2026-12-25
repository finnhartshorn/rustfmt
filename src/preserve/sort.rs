//! Import sorting which leaves line breaks where they are: entries swap places,
//! while whatever separates them stays put.

use rustc_span::DUMMY_SP;

use super::{Kind, Tok, is_skip_attr, lex};
use crate::config::{Config, StyleEdition};
use crate::imports::{UseSegment, UseSegmentKind, UseTree};

/// A `use` or `extern crate` item, with its attributes and comments.
struct Item {
    /// Token indices, inclusive.
    first: usize,
    last: usize,
    is_use: bool,
    /// The `use` or `extern` keyword.
    keyword: usize,
    /// The `;`.
    semi: usize,
    /// Items with `#[macro_use]` or `#[rustfmt::skip]` stay where they are.
    movable: bool,
}

pub(super) fn sort_imports(
    src: &str,
    config: &Config,
    is_selected: &dyn Fn(usize) -> bool,
) -> String {
    let toks = lex(src);
    let mut out = String::with_capacity(src.len());
    let mut copied = 0;
    let mut i = 0;
    while i < toks.len() {
        let Some(mut item) = parse_item(&toks, i) else {
            i += 1;
            continue;
        };
        if !item.movable {
            i = item.last + 1;
            continue;
        }
        // Items with no blank line or comment line between them form a group, as
        // in the rest of rustfmt.
        let is_use = item.is_use;
        let mut group = Vec::new();
        loop {
            let next = item.last + 1;
            group.push(item);
            if toks
                .get(next)
                .is_none_or(|t| t.newlines > 1 || t.kind == Kind::Comment)
            {
                break;
            }
            match parse_item(&toks, next) {
                Some(found) if found.is_use == is_use && found.movable => item = found,
                _ => break,
            }
        }
        i = group.last().unwrap().last + 1;

        let selected = toks[group[0].first..i].iter().all(|t| is_selected(t.line));
        if !selected {
            continue;
        }
        let range = |item: &Item| toks[item.first].start..end(&toks[item.last]);
        let mut sorted: Vec<(Option<UseTree>, &str, String)> = group
            .iter()
            .map(|item| {
                let name = toks[item.keyword..item.semi]
                    .iter()
                    .filter(|t| t.kind == Kind::Ident)
                    .nth(2)
                    .map_or("", |t| t.text);
                let (tree, path_start, path) = if item.is_use {
                    let (tree, path) = use_tree(src, &toks[item.keyword + 1..item.semi], config);
                    (Some(tree), toks[item.keyword + 1].start, path)
                } else {
                    (None, toks[item.keyword].start, String::new())
                };
                let whole = range(item);
                let text = if item.is_use {
                    let path_end = end(&toks[item.semi - 1]);
                    [
                        &src[whole.start..path_start],
                        &path,
                        &src[path_end..whole.end],
                    ]
                    .concat()
                } else {
                    src[whole].to_owned()
                };
                (tree, name, text)
            })
            .collect();
        sorted.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(b.1)));

        for (slot, (_, _, text)) in group.iter().zip(sorted) {
            let slot = range(slot);
            out.push_str(&src[copied..slot.start]);
            out.push_str(&text);
            copied = slot.end;
        }
    }
    out.push_str(&src[copied..]);
    out
}

fn end(tok: &Tok<'_>) -> usize {
    tok.start + tok.text.len()
}

/// The index of the delimiter closing the one at `open`.
fn closing(toks: &[Tok<'_>], open: usize) -> Option<usize> {
    let mut depth = 0usize;
    for (i, tok) in toks.iter().enumerate().skip(open) {
        match tok.kind {
            Kind::Open => depth += 1,
            Kind::Close => {
                depth = depth.checked_sub(1)?;
                if depth == 0 {
                    return Some(i);
                }
            }
            _ => {}
        }
    }
    None
}

/// Parses an item starting at `first`, if it is one which may be moved.
fn parse_item(toks: &[Tok<'_>], first: usize) -> Option<Item> {
    // A comment trailing other code belongs to that code.
    if first > 0 && toks[first].newlines == 0 && toks[first].kind == Kind::Comment {
        return None;
    }
    // Items only start where a statement may, which excludes `+ use<'a>`.
    let before = toks[..first].iter().rev().find(|t| t.kind != Kind::Comment);
    if before.is_some_and(|t| !matches!(t.text, ";" | "{" | "}" | "]")) {
        return None;
    }
    let mut movable = true;
    let mut i = first;
    loop {
        let tok = toks.get(i)?;
        if tok.kind == Kind::Comment {
            // Comments followed by a blank line do not belong to the item.
            if toks.get(i + 1)?.newlines > 1 || tok.text.starts_with("//!") {
                return None;
            }
            i += 1;
        } else if tok.text == "#" && toks.get(i + 1)?.text == "[" {
            if is_skip_attr(&toks[i + 1..]) || toks.get(i + 2)?.text == "macro_use" {
                movable = false;
            }
            i = closing(toks, i + 1)? + 1;
        } else {
            break;
        }
    }
    if toks[i].text == "pub" {
        i += 1;
        if toks.get(i)?.text == "(" {
            i = closing(toks, i)? + 1;
        }
    }
    let keyword = i;
    let is_use = match toks.get(i)?.text {
        "use" => true,
        "extern" if toks.get(i + 1)?.text == "crate" => false,
        _ => return None,
    };
    let semi = keyword + toks[keyword..].iter().position(|t| t.text == ";")?;
    let mut last = semi;
    while toks
        .get(last + 1)
        .is_some_and(|t| t.kind == Kind::Comment && t.newlines == 0)
    {
        last += 1;
    }
    Some(Item {
        first,
        last,
        is_use,
        keyword,
        semi,
        movable,
    })
}

/// Sorts the lists within a path, returning its sort key and new text.
fn use_tree(src: &str, toks: &[Tok<'_>], config: &Config) -> (UseTree, String) {
    let style_edition: StyleEdition = config.style_edition();
    let segment = |kind| UseSegment {
        kind,
        style_edition,
    };
    let mut path = Vec::new();
    let mut text = String::new();
    let (Some(first), Some(last)) = (toks.first(), toks.last()) else {
        return (UseTree::from_path(path, DUMMY_SP), text);
    };
    let mut copied = first.start;
    let mut i = 0;
    while i < toks.len() {
        let tok = &toks[i];
        let alias = || {
            (toks.get(i + 1).is_some_and(|t| t.text == "as"))
                .then(|| toks.get(i + 2).map(|t| t.text.to_owned()))
                .flatten()
        };
        match tok.text {
            "::" if i == 0 => path.push(segment(UseSegmentKind::Ident(String::new(), None))),
            "::" => {}
            "as" => i += 1,
            "self" => path.push(segment(UseSegmentKind::Slf(alias()))),
            "super" => path.push(segment(UseSegmentKind::Super(alias()))),
            "crate" => path.push(segment(UseSegmentKind::Crate(alias()))),
            "*" => path.push(segment(UseSegmentKind::Glob)),
            "{" => {
                if let Some(close) = closing(toks, i) {
                    let inner = &toks[i + 1..close];
                    let (trees, list) = use_list(src, inner, config);
                    if let (Some(a), Some(b)) = (inner.first(), inner.last()) {
                        text.push_str(&src[copied..a.start]);
                        text.push_str(&list);
                        copied = end(b);
                    }
                    path.push(segment(UseSegmentKind::List(trees)));
                    i = close;
                }
            }
            _ if tok.kind == Kind::Ident => {
                let kind = UseSegmentKind::Ident(tok.text.to_owned(), alias());
                path.push(segment(kind));
            }
            _ => {}
        }
        i += 1;
    }
    text.push_str(&src[copied..end(last)]);
    (UseTree::from_path(path, DUMMY_SP), text)
}

/// Sorts the entries between the braces of a list.
fn use_list(src: &str, toks: &[Tok<'_>], config: &Config) -> (Vec<UseTree>, String) {
    let mut entries = Vec::new();
    let mut depth = 0usize;
    let mut start = 0;
    for (i, tok) in toks.iter().enumerate() {
        match tok.kind {
            Kind::Open => depth += 1,
            Kind::Close => depth = depth.saturating_sub(1),
            _ if depth == 0 && tok.text == "," => {
                entries.push(&toks[start..i]);
                start = i + 1;
            }
            _ => {}
        }
    }
    entries.push(&toks[start..]);
    entries.retain(|e| !e.is_empty());
    let (Some(first), Some(last)) = (toks.first(), toks.last()) else {
        return (Vec::new(), String::new());
    };
    let original = &src[first.start..end(last)];

    let mut sorted: Vec<_> = entries
        .iter()
        .map(|entry| use_tree(src, entry, config))
        .collect();
    // Moving comments between lines is not safe, so leave such lists alone.
    if toks.iter().any(|t| t.kind == Kind::Comment) {
        let trees = sorted.into_iter().map(|(tree, _)| tree).collect();
        return (trees, original.to_owned());
    }
    sorted.sort_by(|a, b| a.0.cmp(&b.0));

    let mut text = String::new();
    let mut copied = first.start;
    for (entry, (_, new)) in entries.iter().zip(&sorted) {
        text.push_str(&src[copied..entry[0].start]);
        text.push_str(new);
        copied = end(&entry[entry.len() - 1]);
    }
    text.push_str(&src[copied..end(last)]);
    (sorted.into_iter().map(|(tree, _)| tree).collect(), text)
}
