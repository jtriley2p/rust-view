//! A file's shape: its text with each character replaced by the class of what it is part of.

use crate::lines::is_doc;
use proc_macro2::{Delimiter, Span, TokenStream, TokenTree};
use syn::visit::{self, Visit};

/// Columns between tab stops.
const TAB: usize = 4;

/// Strict keywords. `true` and `false` are literals; `Self` is a type where syn reads one.
const KEYWORDS: &[&str] = &[
    "as", "async", "await", "break", "const", "continue", "crate", "dyn", "else", "enum", "extern",
    "fn", "for", "if", "impl", "in", "let", "loop", "match", "mod", "move", "mut", "pub", "ref",
    "return", "self", "Self", "static", "struct", "super", "trait", "type", "unsafe", "use",
    "where", "while",
];

/// One string per line of `text`, one character per column: a space for whitespace, else the
/// class of what is there. `k` keyword, `t` type, `i` other identifier, `l` literal, `p`
/// punctuation or bracket, `a` attribute, `d` doc comment, `c` comment. Tabs run to the next
/// stop; trailing whitespace is dropped.
pub fn of(text: &str, tokens: TokenStream, file: &syn::File) -> Vec<String> {
    let mut grid = Grid::new(text);
    grid.tokens(tokens);
    Types(&mut grid).visit_file(file);
    grid.lines()
}

/// A cell per character: a space, a tab, or a class.
struct Grid(Vec<Vec<u8>>);

impl Grid {
    /// No token covers a comment, so every character starts as one.
    fn new(text: &str) -> Grid {
        let cell = |c: char| match c {
            '\t' => b'\t',
            c if c.is_whitespace() => b' ',
            _ => b'c',
        };
        Grid(
            text.lines()
                .map(|l| l.chars().map(cell).collect())
                .collect(),
        )
    }

    /// Gives `class` to what `span` covers, whitespace aside.
    fn paint(&mut self, span: Span, class: u8) {
        let (start, end) = (span.start(), span.end());
        for line in start.line..=end.line {
            let Some(cells) = line.checked_sub(1).and_then(|i| self.0.get_mut(i)) else {
                continue;
            };
            let from = if line == start.line { start.column } else { 0 };
            let to = match line == end.line {
                true => end.column.min(cells.len()),
                false => cells.len(),
            };
            for cell in cells.get_mut(from..to).into_iter().flatten() {
                if !matches!(cell, b' ' | b'\t') {
                    *cell = class;
                }
            }
        }
    }

    fn tokens(&mut self, tokens: TokenStream) {
        let mut iter = tokens.into_iter().peekable();
        while let Some(tt) = iter.next() {
            match tt {
                // An attribute is one block. A doc comment lexes as `#[doc = ..]`, all spanning it.
                TokenTree::Punct(p) if p.as_char() == '#' => {
                    let bang =
                        iter.next_if(|t| matches!(t, TokenTree::Punct(p) if p.as_char() == '!'));
                    let attr = iter.next_if(
                        |t| matches!(t, TokenTree::Group(g) if g.delimiter() == Delimiter::Bracket),
                    );
                    let class = match &attr {
                        Some(attr) if is_doc(attr) => b'd',
                        Some(_) => b'a',
                        None => b'p',
                    };
                    for t in [Some(TokenTree::Punct(p)), bang, attr]
                        .into_iter()
                        .flatten()
                    {
                        self.paint(t.span(), class);
                    }
                }
                TokenTree::Group(g) => {
                    self.paint(g.span_open(), b'p');
                    self.paint(g.span_close(), b'p');
                    self.tokens(g.stream());
                }
                TokenTree::Ident(i) => {
                    let class = match i.to_string().as_str() {
                        "true" | "false" => b'l',
                        name if KEYWORDS.contains(&name) => b'k',
                        _ => b'i',
                    };
                    self.paint(i.span(), class);
                }
                TokenTree::Literal(l) => self.paint(l.span(), b'l'),
                TokenTree::Punct(p) => self.paint(p.span(), b'p'),
            }
        }
    }

    fn lines(self) -> Vec<String> {
        let line = |cells: Vec<u8>| {
            let mut out = String::new();
            for cell in cells {
                match cell {
                    b'\t' => {
                        out.push(' ');
                        while !out.len().is_multiple_of(TAB) {
                            out.push(' ');
                        }
                    }
                    class => out.push(class as char),
                }
            }
            out.truncate(out.trim_end().len());
            out
        };
        self.0.into_iter().map(line).collect()
    }
}

/// Paints the names in type position: the last segment of a type's path, a bound's, and an
/// `impl`'s trait.
struct Types<'a>(&'a mut Grid);

impl Types<'_> {
    fn path(&mut self, path: &syn::Path) {
        if let Some(last) = path.segments.last() {
            self.0.paint(last.ident.span(), b't');
        }
    }
}

impl<'ast> Visit<'ast> for Types<'_> {
    fn visit_type_path(&mut self, ty: &'ast syn::TypePath) {
        self.path(&ty.path);
        visit::visit_type_path(self, ty);
    }

    fn visit_trait_bound(&mut self, bound: &'ast syn::TraitBound) {
        self.path(&bound.path);
        visit::visit_trait_bound(self, bound);
    }

    fn visit_item_impl(&mut self, item: &'ast syn::ItemImpl) {
        if let Some((path, _)) = &item.trait_ {
            self.path(path);
        }
        visit::visit_item_impl(self, item);
    }
}

#[cfg(test)]
mod tests {
    fn shape(text: &str) -> Vec<String> {
        let tokens: proc_macro2::TokenStream = text.parse().unwrap();
        super::of(text, tokens.clone(), &syn::parse2(tokens).unwrap())
    }

    #[test]
    fn classes() {
        let text = "\
/// A point.
#[derive(Debug)]
pub struct A {
    x: u8, // col
\ty: Vec<std::io::Error>,
}

impl From<u8> for A {
    fn from(x: u8) -> Self {
        let s = \"a b\";
        /* note */ Self { x, y: vec![] }
    }
}
";
        assert_eq!(
            shape(text),
            [
                "ddd d dddddd",
                "aaaaaaaaaaaaaaaa",
                "kkk kkkkkk i p",
                "    ip ttp cc ccc",
                "    ip tttpiiippiipptttttpp",
                "p",
                "",
                "kkkk ttttpttp kkk t p",
                "    kk iiiipip ttp pp tttt p",
                "        kkk i p ll llp",
                "        cc cccc cc kkkk p ip ip iiippp p",
                "    p",
                "p",
            ]
        );
    }

    #[test]
    fn spans_lines_and_wide_chars() {
        let text = "const S: &str = \"é\n\n  x\"; // é\n\t\tfn f() {}\n";
        assert_eq!(
            shape(text),
            ["kkkkk ip pttt p ll", "", "  llp cc c", "        kk ipp pp"]
        );
    }
}
