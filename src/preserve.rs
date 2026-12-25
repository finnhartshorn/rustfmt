//! Formatting for the `preserve_line_breaks` option.
//!
//! Instead of rebuilding code from the AST, this pass keeps every line break the
//! author wrote and only changes whitespace: indentation, spacing around common
//! punctuation, trailing whitespace and runs of blank lines.

use rustc_lexer::{FrontmatterAllowed, TokenKind, tokenize};

use crate::config::Config;

mod sort;

#[derive(Clone, Copy, PartialEq, Debug)]
enum Kind {
    Ident,
    Lifetime,
    Literal,
    Punct,
    Open,
    Close,
    Comment,
}

#[derive(Debug)]
struct Tok<'a> {
    kind: Kind,
    text: &'a str,
    /// Number of newlines between the previous token and this one.
    newlines: usize,
    /// Whitespace between the previous token and this one.
    space: &'a str,
    /// 1-based line in the input on which the token starts.
    line: usize,
    /// Byte offset in the input.
    start: usize,
}

/// Punctuation which the lexer yields one character at a time, longest first.
const COMPOUND: &[&str] = &[
    "<<=", ">>=", "...", "..=", "::", "->", "=>", "==", "!=", "<=", ">=", "&&", "||", "+=", "-=",
    "*=", "/=", "%=", "^=", "&=", "|=", "<<", ">>", "..",
];

fn lex(src: &str) -> Vec<Tok<'_>> {
    let mut toks: Vec<Tok<'_>> = Vec::new();
    let mut pos = rustc_lexer::strip_shebang(src).unwrap_or(0);
    let mut line = 1;
    if pos > 0 {
        toks.push(Tok {
            kind: Kind::Comment,
            text: &src[..pos],
            newlines: 0,
            space: "",
            line,
            start: 0,
        });
    }

    let mut space_start = pos;
    let raw: Vec<_> = tokenize(&src[pos..], FrontmatterAllowed::No).collect();
    let mut i = 0;
    while i < raw.len() {
        let mut len = raw[i].len as usize;
        let kind = match raw[i].kind {
            TokenKind::Whitespace => {
                pos += len;
                i += 1;
                continue;
            }
            TokenKind::LineComment { .. } | TokenKind::BlockComment { .. } => Kind::Comment,
            TokenKind::Ident
            | TokenKind::RawIdent
            | TokenKind::InvalidIdent
            | TokenKind::UnknownPrefix => Kind::Ident,
            TokenKind::Lifetime { .. } | TokenKind::RawLifetime => Kind::Lifetime,
            TokenKind::Literal { .. } => Kind::Literal,
            TokenKind::OpenParen | TokenKind::OpenBrace | TokenKind::OpenBracket => Kind::Open,
            TokenKind::CloseParen | TokenKind::CloseBrace | TokenKind::CloseBracket => Kind::Close,
            _ => Kind::Punct,
        };
        let mut count = 1;
        if kind == Kind::Punct {
            let rest = &src[pos..];
            if let Some(op) = COMPOUND.iter().find(|op| rest.starts_with(**op)) {
                len = op.len();
                count = op.len();
            }
        }

        let space = &src[space_start..pos];
        let newlines = space.matches('\n').count();
        line += newlines;
        let mut text = &src[pos..pos + len];
        if kind == Kind::Comment && text.starts_with("//") {
            text = text.trim_end();
        }
        toks.push(Tok {
            kind,
            text,
            newlines,
            space,
            line,
            start: pos,
        });
        line += text.matches('\n').count();
        space_start = pos + text.len();
        pos += len;
        i += count;
    }
    toks
}

/// An open delimiter (including a `<` which ends its line).
struct Frame {
    open: &'static str,
    /// Indentation level of the line holding the opener.
    outer: usize,
    /// Indentation level of lines inside the delimiters.
    inner: usize,
    /// Level of the last line which started a new expression.
    anchor: usize,
    /// Level shared by the `.method()` lines of the current chain.
    chain: Option<usize>,
    /// Level shared by lines which start with a binary operator.
    operator: Option<usize>,
    /// Whether we are between `where` and the body it belongs to.
    in_where: bool,
    /// Whether the delimiters are the body of a `macro_rules!` definition.
    is_macro: bool,
}

impl Frame {
    fn new(open: &'static str, outer: usize, inner: usize, is_macro: bool) -> Frame {
        Frame {
            open,
            outer,
            inner,
            // Until a new line starts, continuations are of an expression on
            // the opener's line.
            anchor: outer,
            chain: None,
            operator: None,
            in_where: false,
            is_macro,
        }
    }

    fn start_expression(&mut self, level: usize) {
        self.anchor = level;
        self.chain = None;
        self.operator = None;
    }
}

fn is_keyword(s: &str) -> bool {
    matches!(
        s,
        "as" | "async"
            | "await"
            | "break"
            | "const"
            | "continue"
            | "dyn"
            | "else"
            | "enum"
            | "extern"
            | "fn"
            | "for"
            | "if"
            | "impl"
            | "in"
            | "let"
            | "loop"
            | "match"
            | "mod"
            | "move"
            | "mut"
            | "pub"
            | "ref"
            | "return"
            | "static"
            | "struct"
            | "trait"
            | "type"
            | "unsafe"
            | "use"
            | "where"
            | "while"
            | "yield"
    )
}

/// Whether an expression may end with this token.
fn ends_operand(tok: &Tok<'_>) -> bool {
    match tok.kind {
        Kind::Ident => !is_keyword(tok.text),
        Kind::Literal => true,
        Kind::Close => tok.text != "}",
        _ => tok.text == "?",
    }
}

/// Whether a line starting with `tok` continues the expression before it.
fn leads_continuation(tok: &Tok<'_>, next: Option<&Tok<'_>>, prev: &Tok<'_>) -> bool {
    match tok.text {
        "." | "?" | "&&" | "||" | "+" | "/" | "=" | "==" | "!=" | "<=" | ">=" | "^" | "|"
        | "->" | "=>" | "+=" | "-=" | "*=" | "/=" | "<<" => true,
        ".." | "..=" | "-" | "*" | "&" | "<" | ">" | "%" => {
            // These may also start a new expression.
            ends_operand(prev) && next.is_some_and(|n| n.space == " ")
        }
        "as" => true,
        _ => false,
    }
}

/// Whether a line ending with `tok` is unfinished.
fn trails_continuation(tok: &Tok<'_>) -> bool {
    matches!(
        tok.text,
        "=" | "=>"
            | "->"
            | "&&"
            | "||"
            | "+"
            | "-"
            | "*"
            | "/"
            | "%"
            | "^"
            | "|"
            | "&"
            | "=="
            | "!="
            | "<="
            | ">="
            | "+="
            | "-="
            | "*="
            | "/="
            | "|="
            | "&="
    )
}

/// Whether a `=>` follows before the current expression or pattern ends.
fn precedes_fat_arrow(rest: &[Tok<'_>]) -> bool {
    let mut depth = 0usize;
    for tok in rest {
        match tok.kind {
            Kind::Open => depth += 1,
            Kind::Close if depth == 0 => return false,
            Kind::Close => depth -= 1,
            _ if depth == 0 && tok.text == "=>" => return true,
            _ if depth == 0 && matches!(tok.text, "," | ";") => return false,
            _ => {}
        }
    }
    false
}

/// Computes the indentation level of a line starting with `toks[i]`.
fn line_level(
    toks: &[Tok<'_>],
    i: usize,
    stack: &mut [Frame],
    closing_level: Option<usize>,
) -> usize {
    let tok = &toks[i];
    let angle = stack.last().is_some_and(|f| f.open == "<");
    let frame = stack.last_mut().unwrap();
    if tok.kind == Kind::Close || (angle && tok.text.starts_with('>')) {
        return frame.outer;
    }

    let prev = toks[..i].iter().rev().find(|t| t.kind != Kind::Comment);
    let Some(prev) = prev else {
        return frame.inner;
    };
    if tok.text == "where" {
        frame.in_where = true;
        return frame.anchor;
    }
    if frame.in_where {
        return if tok.text == "{" {
            frame.anchor
        } else {
            frame.anchor + 1
        };
    }

    let separated = matches!(prev.text, "{" | "(" | "[" | "," | ";");
    // A match guard on its own line.
    if tok.text == "if" && !separated && ends_operand(prev) && precedes_fat_arrow(&toks[i..]) {
        let level = frame.inner + 1;
        frame.start_expression(level);
        return level;
    }
    // Alternatives of a match arm's pattern line up with each other.
    let or_pattern = tok.text == "|" && precedes_fat_arrow(&toks[i..]);
    if !separated && !or_pattern && leads_continuation(tok, toks.get(i + 1), prev) {
        if matches!(tok.text, "." | "?") {
            let level = frame
                .chain
                .unwrap_or_else(|| match (closing_level, frame.operator) {
                    (Some(level), _) => level,
                    (None, operator) => operator.unwrap_or(frame.anchor) + 1,
                });
            frame.chain = Some(level);
            return level;
        }
        let level = frame.operator.unwrap_or(frame.anchor + 1);
        frame.operator = Some(level);
        frame.chain = None;
        return level;
    }
    // Keep a brace which follows a multi-line header level with the header.
    if tok.text == "{" && (prev.text == "=>" || !trails_continuation(prev)) {
        return frame.inner;
    }
    // A trailing `|` closes a closure's parameters, so does not count.
    // An operator touching what precedes it, as in `$(..)*`, is not binary.
    let spaced = !prev.space.is_empty();
    if spaced && trails_continuation(prev) && !matches!(prev.text, "|" | "||") {
        let level = frame.chain.or(frame.operator).unwrap_or(frame.anchor) + 1;
        frame.start_expression(level);
        return level;
    }
    frame.start_expression(frame.inner);
    frame.inner
}

/// How an operator token is used, which decides the spacing around it.
#[derive(Clone, Copy, PartialEq, Debug)]
enum Role {
    Other,
    Unary,
    Binary,
    /// The `|` before a closure's parameters.
    ClosureOpen,
    /// The `|` after a closure's parameters, or the `||` of one without any.
    ClosureClose,
    /// The optional `|` before the first alternative of a pattern.
    LeadingPipe,
}

/// Whether `toks[i]` has an expression or type to its left.
fn follows_operand(toks: &[Tok<'_>], i: usize) -> bool {
    let Some(prev) = i.checked_sub(1).map(|j| &toks[j]) else {
        return false;
    };
    if !ends_operand(prev) {
        return false;
    }
    match prev.text {
        // `pub(crate) &T` in a tuple struct.
        ")" => !(i >= 4 && toks[i - 4].text == "pub"),
        // An attribute on a statement such as `*x = 1`.
        "]" => !closes_attribute(&toks[..i]),
        _ => true,
    }
}

fn closes_attribute(toks: &[Tok<'_>]) -> bool {
    let mut depth = 0usize;
    for (i, tok) in toks.iter().enumerate().rev() {
        match tok.kind {
            Kind::Close => depth += 1,
            Kind::Open => {
                depth = depth.saturating_sub(1);
                if depth == 0 {
                    return i > 0 && matches!(toks[i - 1].text, "#" | "!");
                }
            }
            _ => {}
        }
    }
    false
}

fn operator_roles(toks: &[Tok<'_>]) -> Vec<Role> {
    let mut roles = vec![Role::Other; toks.len()];
    let mut depth = 0usize;
    // The delimiter depth of a closure whose parameters we are inside.
    let mut closure = None;
    for (i, tok) in toks.iter().enumerate() {
        let after_brace = i > 0 && toks[i - 1].text == "}";
        match tok.text {
            _ if tok.kind == Kind::Open => depth += 1,
            _ if tok.kind == Kind::Close => depth = depth.saturating_sub(1),
            "|" if closure == Some(depth) => {
                roles[i] = Role::ClosureClose;
                closure = None;
            }
            "|" if follows_operand(toks, i) => roles[i] = Role::Binary,
            "|" if i > 0
                && matches!(toks[i - 1].text, "{" | "}" | "," | "(")
                && precedes_fat_arrow(&toks[i..]) =>
            {
                roles[i] = Role::LeadingPipe;
            }
            "|" => {
                roles[i] = Role::ClosureOpen;
                closure = Some(depth);
            }
            "||" if !follows_operand(toks, i) => roles[i] = Role::ClosureClose,
            // After a block it could be either, so leave it as written.
            "-" | "*" | "&" | "&&" if after_brace => {}
            // These are never unary, whatever precedes them.
            "+" | "/" | "%" | "^" => roles[i] = Role::Binary,
            "-" | "*" | "&" | "&&" | "||" | "<<" if follows_operand(toks, i) => {
                roles[i] = Role::Binary;
            }
            "-" | "*" | "&" | "&&" | "!" if !follows_operand(toks, i) => roles[i] = Role::Unary,
            _ => {}
        }
    }
    roles
}

/// Whether `tok` can be the start of an operand.
fn starts_operand(tok: &Tok<'_>) -> bool {
    match tok.kind {
        Kind::Ident | Kind::Literal | Kind::Lifetime => true,
        Kind::Open => tok.text != "{",
        _ => matches!(
            tok.text,
            "-" | "*" | "&" | "&&" | "!" | "|" | "||" | "<" | "::"
        ),
    }
}

/// The whitespace to put between two tokens which share a line.
fn spacing<'a>(
    toks: &[Tok<'a>],
    roles: &[Role],
    i: usize,
    in_macro: bool,
    in_use: bool,
) -> &'a str {
    let prev = &toks[i - 1];
    let tok = &toks[i];
    // Alignment before comments is the author's choice.
    if tok.kind == Kind::Comment {
        return tok.space;
    }
    let single = if tok.space.is_empty() { "" } else { " " };
    if in_macro || prev.kind == Kind::Comment {
        return single;
    }
    // Metavariables and `quote!` interpolation are not Rust operators.
    let interpolates = |t: &Tok<'_>| matches!(t.text, "$" | "#");
    let binary = |j: usize| {
        roles[j] == Role::Binary
            && toks
                .get(j + 1)
                .is_some_and(|n| starts_operand(n) || n.newlines > 0)
            && !interpolates(&toks[j - 1])
    };

    match (prev.text, tok.text) {
        (_, "," | ";") => "",
        ("(" | "[", _) | (_, ")" | "]") => "",
        ("{", "}") => "",
        ("{", _) if in_use => "",
        (_, "}") if in_use => "",
        ("{", _) | (_, "}") => " ",
        (",", _) | (";", _) => " ",
        ("::", _) => "",
        (_, ":") => "",
        (":", _) => " ",
        (".", _) if tok.kind == Kind::Ident || tok.kind == Kind::Literal => "",
        (_, ".") if ends_operand(prev) => "",
        _ if roles[i - 1] == Role::Unary && starts_operand(tok) => "",
        _ if roles[i - 1] == Role::ClosureOpen || roles[i] == Role::ClosureClose => {
            // `move ||` keeps its space.
            if tok.text == "||" { single } else { "" }
        }
        _ if matches!(roles[i - 1], Role::ClosureClose | Role::LeadingPipe) => " ",
        _ if binary(i) || binary(i - 1) => " ",
        (_, "{") if !matches!(prev.text, "::" | "$" | "#" | "<") => " ",
        (_, "=" | "=>" | "->" | "==" | "!=" | "+=" | "-=" | "*=" | "/=" | "|=" | "&=") => " ",
        ("=" | "=>" | "->" | "==" | "!=" | "+=" | "-=" | "*=" | "/=" | "|=" | "&=", _) => " ",
        _ => single,
    }
}

/// Reformats `src` without adding or removing any line breaks, apart from
/// collapsing runs of blank lines. `is_selected` receives 1-based input line
/// numbers; lines for which it returns `false` are left as they are.
fn reindent(src: &str, config: &Config, is_selected: &dyn Fn(usize) -> bool) -> String {
    let toks = lex(src);
    let roles = operator_roles(&toks);
    let tab_spaces = config.tab_spaces();
    let hard_tabs = config.hard_tabs();
    let max_newlines = config.blank_lines_upper_bound() + 1;
    let min_newlines = config.blank_lines_lower_bound() + 1;

    let mut out = String::with_capacity(src.len());
    let mut stack = vec![Frame::new("", 0, 0, false)];
    let mut level = 0;
    // Set while inside an item marked `#[rustfmt::skip]`: the stack depth of
    // the attribute.
    let mut skip_depth: Option<usize> = None;
    let mut in_use = false;
    // The level of the current line, if it started with a closing delimiter.
    let mut closing_level = None;

    for i in 0..toks.len() {
        let tok = &toks[i];
        let in_macro = stack.last().unwrap().is_macro;
        let verbatim = skip_depth.is_some() || !is_selected(tok.line);

        if i == 0 || tok.newlines > 0 {
            // Comments take the level of the code which follows them.
            let code = (i..toks.len()).find(|&j| toks[j].kind != Kind::Comment);
            level = match code {
                Some(j) if j == i => line_level(&toks, i, &mut stack, closing_level),
                Some(j) if toks[j].kind != Kind::Close => {
                    line_level(&toks, j, &mut stack, closing_level)
                }
                _ => stack.last().unwrap().inner,
            };
            if tok.kind != Kind::Comment {
                closing_level = (tok.kind == Kind::Close).then_some(level);
            }
        }

        if verbatim {
            out.push_str(tok.space);
        } else if i == 0 || tok.newlines > 0 {
            if i > 0 {
                let newlines = if min_newlines > 1 {
                    tok.newlines
                        .clamp(min_newlines, max_newlines.max(min_newlines))
                } else {
                    tok.newlines.min(max_newlines)
                };
                out.extend(std::iter::repeat_n('\n', newlines));
            }
            if hard_tabs {
                out.extend(std::iter::repeat_n('\t', level));
            } else {
                out.extend(std::iter::repeat_n(' ', level * tab_spaces));
            }
        } else {
            out.push_str(spacing(&toks, &roles, i, in_macro, in_use));
        }
        match tok.space.rfind('\n') {
            Some(newline) if !verbatim && tok.text.starts_with("/*") => {
                let old = &tok.space[newline + 1..];
                let new = &out[out.rfind('\n').map_or(0, |n| n + 1)..].to_owned();
                push_shifted(&mut out, tok.text, old, new);
            }
            _ => out.push_str(tok.text),
        }

        match tok.kind {
            Kind::Ident if tok.text == "use" => in_use = true,
            Kind::Open => {
                let open = match tok.text {
                    "(" => "(",
                    "[" => "[",
                    _ => "{",
                };
                let is_macro = in_macro
                    || (tok.text == "{" && i >= 1 && toks[i - 1].text == "!")
                    || (i >= 3 && toks[i - 3].text == "macro_rules" && toks[i - 2].text == "!");
                let frame = stack.last_mut().unwrap();
                if tok.text == "{" {
                    frame.in_where = false;
                }
                // A body's brace on its own line indents from its header.
                stack.push(Frame::new(open, level, level + 1, is_macro));
            }
            Kind::Close => {
                if stack.last().is_some_and(|f| f.open == "<") {
                    stack.pop();
                }
                if stack.len() > 1 {
                    stack.pop();
                }
                if skip_depth == Some(stack.len()) && tok.text == "}" {
                    skip_depth = None;
                }
            }
            Kind::Punct => {
                let ends_line = toks.get(i + 1).is_none_or(|n| n.newlines > 0);
                if tok.text == "<" && ends_line {
                    stack.push(Frame::new("<", level, level + 1, in_macro));
                } else if tok.text.starts_with('>') && stack.last().unwrap().open == "<" {
                    stack.pop();
                }
                if matches!(tok.text, ";" | ",") {
                    let depth = stack.len();
                    let frame = stack.last_mut().unwrap();
                    frame.chain = None;
                    frame.operator = None;
                    if tok.text == ";" {
                        frame.in_where = false;
                        in_use = false;
                    }
                    if skip_depth == Some(depth) {
                        skip_depth = None;
                    }
                }
            }
            _ => {}
        }

        // `#[rustfmt::skip]` covers the item or statement which follows it.
        if tok.text == "#" && is_skip_attr(&toks[i + 1..]) && skip_depth.is_none() {
            skip_depth = Some(stack.len());
        }
    }

    if !out.is_empty() {
        out.push('\n');
    }
    out
}

/// Appends a block comment, moving its later lines from indentation `old` to
/// `new` so that they keep their position relative to the first.
fn push_shifted(out: &mut String, comment: &str, old: &str, new: &str) {
    for (i, line) in comment.split('\n').enumerate() {
        if i == 0 {
            out.push_str(line);
            continue;
        }
        out.push('\n');
        match line.strip_prefix(old) {
            Some(rest) if !rest.trim().is_empty() => {
                out.push_str(new);
                out.push_str(rest);
            }
            _ => out.push_str(line),
        }
    }
}

fn is_skip_attr(rest: &[Tok<'_>]) -> bool {
    let text: Vec<_> = rest.iter().take(5).map(|t| t.text).collect();
    matches!(
        text[..],
        ["[", "rustfmt", "::", "skip", "]"] | ["[", "rustfmt_skip", "]", ..]
    )
}

/// The parts of the source which formatting must not change.
fn significant(src: &str) -> Vec<&str> {
    lex(src)
        .into_iter()
        .flat_map(|t| {
            let block = t.text.starts_with("/*");
            t.text
                .split('\n')
                .map(move |line| if block { line.trim_start() } else { line })
        })
        .collect()
}

/// Formats `src`, returning it unchanged if the result would differ in anything
/// but whitespace.
pub(crate) fn format(src: &str, config: &Config, is_selected: &dyn Fn(usize) -> bool) -> String {
    let sorted = if config.reorder_imports() {
        sort::sort_imports(src, config, is_selected)
    } else {
        src.to_owned()
    };
    let out = reindent(&sorted, config, is_selected);
    if significant(&sorted) == significant(&out) {
        out
    } else {
        src.to_owned()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fmt(src: &str) -> String {
        format(src, &Config::default(), &|_| true)
    }

    #[track_caller]
    fn unchanged(src: &str) {
        assert_eq!(fmt(src), src);
    }

    #[test]
    fn keeps_long_and_short_lines() {
        let long = format!("fn f() {{\n    g({}b);\n}}\n", "a, ".repeat(80));
        unchanged(&long);
        unchanged("fn f() {\n    g(\n        a,\n        b,\n    );\n}\n");
        unchanged("fn f() { g(a, b) }\n");
        unchanged("fn f() {\n    g(a, b,\n        c);\n}\n");
    }

    #[test]
    fn fixes_indentation() {
        assert_eq!(
            fmt("fn f() {\ng(a,\nb);\n      }\n"),
            "fn f() {\n    g(a,\n        b);\n}\n"
        );
        assert_eq!(
            fmt("fn f() {\nfoo(bar(|x| {\nx\n}));\n}\n"),
            "fn f() {\n    foo(bar(|x| {\n        x\n    }));\n}\n"
        );
    }

    #[test]
    fn indents_continuations() {
        unchanged(
            "fn f() {\n    a.b()\n        .c(|x| {\n            x\n        })\n        .d();\n}\n",
        );
        unchanged("fn f() {\n    let x =\n        a\n            .b();\n}\n");
        unchanged("fn f() {\n    if a\n        && b\n    {\n        c();\n    }\n}\n");
        unchanged("fn f<T>(t: T)\nwhere\n    T: A,\n    T: B,\n{\n}\n");
        unchanged("fn f(\n    a: Vec<\n        u8,\n    >,\n) {\n}\n");
        unchanged("match a {\n    A\n    | B => {}\n    C =>\n        d,\n    _ => {}\n}\n");
    }

    #[test]
    fn fixes_spacing() {
        assert_eq!(
            fmt("fn  f(a :u8,b: u8)->u8{a+b}\n"),
            "fn f(a: u8, b: u8) -> u8 { a + b }\n"
        );
        assert_eq!(fmt("use a::{ b , c };\n"), "use a::{b, c};\n");
        unchanged("const A: Key<{ B }> = Key::new();\n");
    }

    #[test]
    fn spaces_binary_operators() {
        let check = |input: &str, expected: &str| {
            let wrap = |body| format!("fn f() {{ {body} }}\n");
            assert_eq!(fmt(&wrap(input)), wrap(expected));
        };
        check("a -b; a- b; a+b; a  *-b", "a - b; a - b; a + b; a * -b");
        check(
            "a &&b; a|b; g(x)-1; y? &z",
            "a && b; a | b; g(x) - 1; y? & z",
        );
        check("{} +1; h::<dyn A<B>+C>()", "{} + 1; h::<dyn A<B> + C>()");
        check("println!(\"{}\", a -b)", "println!(\"{}\", a - b)");
    }

    #[test]
    fn attaches_unary_operators() {
        assert_eq!(
            fmt("fn f(a: & u8, b: & 'a mut u8) { - 1 + * a; g(& mut b, ! c, && d) }\n"),
            "fn f(a: &u8, b: &'a mut u8) { -1 + *a; g(&mut b, !c, &&d) }\n"
        );
        unchanged("struct S(pub(crate) &'static u8, *const u8);\n");
        unchanged("fn f() {\n    #[cfg(x)]\n    *a = 1;\n    if b {} *c = 2;\n}\n");
    }

    #[test]
    fn keeps_closures_patterns_and_generics() {
        unchanged("fn f() { g(|a| a, || b, move |c: Vec<u8>| *c, x < y, Vec::<u8>::new()) }\n");
        unchanged("fn f() {\n    match a {\n        | B | C => {}\n    }\n}\n");
        unchanged("fn f() -> ! { loop {} }\n");
        unchanged("use a::*;\n");
        unchanged("macro_rules! m {\n    ($($x:tt)*) => {\n        $($x)*\n    };\n}\n");
    }

    #[test]
    fn leaves_operators_which_end_a_line() {
        unchanged("fn f() {\n    a +\n        b\n}\n");
        unchanged("fn f() {\n    a\n        - c\n}\n");
    }

    #[test]
    fn leaves_strings_and_skipped_items() {
        unchanged("const A: &str = \"  a\n  b  \";\n");
        unchanged("#[rustfmt::skip]\nfn  f() {\n  g( );\n}\nfn h() {}\n");
    }

    #[test]
    fn handles_comments_and_blank_lines() {
        assert_eq!(
            fmt("fn f() {\n// a   \n\n\n\nb(); // c\n  // d\n}\n"),
            "fn f() {\n    // a\n\n    b(); // c\n    // d\n}\n"
        );
    }

    #[test]
    fn moves_block_comments_with_their_first_line() {
        assert_eq!(
            fmt("fn f() {\n/* a\n * b\n */\n}\n"),
            "fn f() {\n    /* a\n     * b\n     */\n}\n"
        );
    }

    #[test]
    fn sorts_imports_without_moving_line_breaks() {
        assert_eq!(
            fmt("use b::c;\nuse a::{z, y,\n    x};\n\nuse a::a;\n"),
            "use a::{x, y,\n    z};\nuse b::c;\n\nuse a::a;\n"
        );
        assert_eq!(
            fmt("// about b\nuse b; // b\n#[cfg(x)]\nuse a::{d::{f, e}, c, self};\n"),
            "#[cfg(x)]\nuse a::{self, c, d::{e, f}};\n// about b\nuse b; // b\n"
        );
    }

    #[test]
    fn keeps_order_where_it_matters() {
        unchanged("use b;\n// next group\nuse a;\n");
        unchanged("#[macro_use]\nextern crate b;\nextern crate a;\n");
        unchanged("#[rustfmt::skip]\nuse b::{d, c};\nuse a;\n");
        unchanged("use a::{\n    c, // c\n    b,\n};\n");
    }

    #[test]
    fn respects_line_selection() {
        let src = "fn f() {\na();\nb();\n}\n";
        let out = format(src, &Config::default(), &|line| line == 3);
        assert_eq!(out, "fn f() {\na();\n    b();\n}\n");
    }
}
