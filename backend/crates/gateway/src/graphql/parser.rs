//! A GraphQL document parser that keeps only what the gateway decides on: operations, fragments,
//! and their selection sets. Values, variables and directives are read for syntax and dropped.
//!
//! Bounded like graphql-java's operation parser: characters, tokens and rule depth, which is what
//! keeps a hostile document from costing more to read than to refuse. Type-system definitions are
//! recognised (so a request carrying one can be refused by name) but skipped, not parsed.

pub const MAX_CHARACTERS: usize = 1024 * 1024;
pub const MAX_TOKENS: usize = 15_000;
pub const MAX_RULE_DEPTH: usize = 500;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Query,
    Mutation,
    Subscription,
}

#[derive(Debug)]
pub enum Definition<'a> {
    Operation { kind: Kind, name: Option<&'a str>, selection: Vec<Selection<'a>> },
    Fragment { name: &'a str, selection: Vec<Selection<'a>> },
    TypeSystem,
}

#[derive(Debug)]
pub enum Selection<'a> {
    Field { alias: Option<&'a str>, name: &'a str, selection: Option<Vec<Selection<'a>>> },
    Inline { selection: Vec<Selection<'a>> },
    Spread { name: &'a str },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Tok<'a> {
    Punct(&'a str),
    Name(&'a str),
    Int,
    Float,
    Str,
    Eof,
}

#[derive(Debug, Clone, Copy)]
struct Token<'a> {
    tok: Tok<'a>,
    text: &'a str,
    line: usize,
    column: usize,
}

struct Lexer<'a> {
    src: &'a str,
    pos: usize,
    line: usize,
    line_start: usize,
}

fn syntax(text: &str, line: usize, column: usize) -> String {
    format!("Invalid syntax with offending token '{text}' at line {line} column {column}")
}

impl<'a> Lexer<'a> {
    fn bytes(&self) -> &'a [u8] {
        self.src.as_bytes()
    }

    fn skip_ignored(&mut self) {
        let b = self.bytes();
        while self.pos < b.len() {
            match b[self.pos] {
                b' ' | b'\t' | b',' => self.pos += 1,
                b'\n' => {
                    self.pos += 1;
                    self.line += 1;
                    self.line_start = self.pos;
                }
                b'\r' => {
                    self.pos += 1;
                    if self.pos < b.len() && b[self.pos] == b'\n' {
                        self.pos += 1;
                    }
                    self.line += 1;
                    self.line_start = self.pos;
                }
                b'#' => {
                    while self.pos < b.len() && b[self.pos] != b'\n' && b[self.pos] != b'\r' {
                        self.pos += 1;
                    }
                }
                0xEF if b[self.pos..].starts_with(&[0xEF, 0xBB, 0xBF]) => self.pos += 3,
                _ => return,
            }
        }
    }

    fn next(&mut self) -> Result<Token<'a>, String> {
        self.skip_ignored();
        let b = self.bytes();
        let start = self.pos;
        let line = self.line;
        let column = start - self.line_start + 1;
        let src = self.src;
        let token = |tok, end: usize| Token { tok, text: &src[start..end], line, column };
        if start >= b.len() {
            return Ok(Token { tok: Tok::Eof, text: "<EOF>", line, column });
        }
        let c = b[start];
        match c {
            b'!' | b'$' | b'&' | b'(' | b')' | b':' | b'=' | b'@' | b'[' | b']' | b'{' | b'|' | b'}' => {
                self.pos += 1;
                Ok(Token {
                    tok: Tok::Punct(&self.src[start..start + 1]),
                    text: &self.src[start..start + 1],
                    line,
                    column,
                })
            }
            b'.' => {
                if b[start..].starts_with(b"...") {
                    self.pos += 3;
                    Ok(Token { tok: Tok::Punct("..."), text: "...", line, column })
                } else {
                    Err(syntax(".", line, column))
                }
            }
            b'_' | b'a'..=b'z' | b'A'..=b'Z' => {
                let mut end = start + 1;
                while end < b.len() && (b[end] == b'_' || b[end].is_ascii_alphanumeric()) {
                    end += 1;
                }
                self.pos = end;
                Ok(Token { tok: Tok::Name(&self.src[start..end]), text: &self.src[start..end], line, column })
            }
            b'-' | b'0'..=b'9' => {
                let mut end = start;
                if b[end] == b'-' {
                    end += 1;
                }
                let digits = |mut e: usize| {
                    let from = e;
                    while e < b.len() && b[e].is_ascii_digit() {
                        e += 1;
                    }
                    (e, e - from)
                };
                let (e, n) = digits(end);
                if n == 0 || (n > 1 && b[end] == b'0') {
                    return Err(syntax(&self.src[start..e.max(start + 1).min(b.len())], line, column));
                }
                end = e;
                let mut float = false;
                if end < b.len() && b[end] == b'.' {
                    let (e, n) = digits(end + 1);
                    if n == 0 {
                        return Err(syntax(&self.src[start..e], line, column));
                    }
                    end = e;
                    float = true;
                }
                if end < b.len() && (b[end] == b'e' || b[end] == b'E') {
                    let mut e = end + 1;
                    if e < b.len() && (b[e] == b'+' || b[e] == b'-') {
                        e += 1;
                    }
                    let (e, n) = digits(e);
                    if n == 0 {
                        return Err(syntax(&self.src[start..e], line, column));
                    }
                    end = e;
                    float = true;
                }
                if end < b.len() && (b[end] == b'.' || b[end] == b'_' || b[end].is_ascii_alphabetic()) {
                    return Err(syntax(&self.src[start..end + 1], line, column));
                }
                self.pos = end;
                Ok(token(if float { Tok::Float } else { Tok::Int }, end))
            }
            b'"' => {
                if b[start..].starts_with(b"\"\"\"") {
                    let mut i = start + 3;
                    loop {
                        if i >= b.len() {
                            return Err(syntax(&self.src[start..], line, column));
                        }
                        if b[i..].starts_with(b"\\\"\"\"") {
                            i += 4;
                        } else if b[i..].starts_with(b"\"\"\"") {
                            i += 3;
                            break;
                        } else {
                            if b[i] == b'\n' || (b[i] == b'\r' && b.get(i + 1) != Some(&b'\n')) {
                                self.line += 1;
                                self.line_start = i + 1;
                            } else if b[i] == b'\r' {
                                // \r\n: counted at the \n.
                            }
                            i += 1;
                        }
                    }
                    self.pos = i;
                    return Ok(Token { tok: Tok::Str, text: &self.src[start..i], line, column });
                }
                let mut i = start + 1;
                loop {
                    if i >= b.len() || b[i] == b'\n' || b[i] == b'\r' {
                        return Err(syntax(&self.src[start..i.min(b.len())], line, column));
                    }
                    match b[i] {
                        b'"' => {
                            i += 1;
                            break;
                        }
                        b'\\' => match b.get(i + 1) {
                            Some(b'"' | b'\\' | b'/' | b'b' | b'f' | b'n' | b'r' | b't') => i += 2,
                            Some(b'u') => {
                                if b.len() < i + 6 || !b[i + 2..i + 6].iter().all(u8::is_ascii_hexdigit) {
                                    return Err(syntax(&self.src[start..(i + 2).min(b.len())], line, column));
                                }
                                i += 6;
                            }
                            _ => return Err(syntax(&self.src[start..(i + 1).min(b.len())], line, column)),
                        },
                        _ => i += 1,
                    }
                }
                self.pos = i;
                Ok(Token { tok: Tok::Str, text: &self.src[start..i], line, column })
            }
            _ => {
                let ch = self.src[start..].chars().next().unwrap_or('?');
                Err(syntax(&ch.to_string(), line, column))
            }
        }
    }
}

struct Parser<'a> {
    lexer: Lexer<'a>,
    current: Token<'a>,
    tokens: usize,
    depth: usize,
}

const TYPE_SYSTEM: &[&str] =
    &["schema", "scalar", "type", "interface", "union", "enum", "input", "directive", "extend"];
const EXECUTABLE: &[&str] = &["query", "mutation", "subscription", "fragment"];

/// Parses a document. An `Err` carries the sentence the caller reads.
pub fn parse(source: &str) -> Result<Vec<Definition<'_>>, String> {
    if source.chars().count() > MAX_CHARACTERS {
        return Err(format!(
            "More than {MAX_CHARACTERS} characters have been presented. To prevent Denial Of Service attacks, parsing has been cancelled."
        ));
    }
    let mut lexer = Lexer { src: source, pos: 0, line: 1, line_start: 0 };
    let current = lexer.next()?;
    let mut parser = Parser { lexer, current, tokens: 1, depth: 0 };
    let mut definitions = Vec::new();
    loop {
        if parser.current.tok == Tok::Eof {
            break;
        }
        definitions.push(parser.definition()?);
    }
    if definitions.is_empty() {
        return Err(parser.unexpected());
    }
    Ok(definitions)
}

impl<'a> Parser<'a> {
    fn unexpected(&self) -> String {
        syntax(self.current.text, self.current.line, self.current.column)
    }

    fn advance(&mut self) -> Result<Token<'a>, String> {
        let previous = self.current;
        self.current = self.lexer.next()?;
        if self.current.tok != Tok::Eof {
            self.tokens += 1;
            if self.tokens > MAX_TOKENS {
                return Err(format!(
                    "More than {MAX_TOKENS} 'grammar' tokens have been presented. To prevent Denial Of Service attacks, parsing has been cancelled."
                ));
            }
        }
        Ok(previous)
    }

    fn enter(&mut self) -> Result<(), String> {
        self.depth += 1;
        if self.depth > MAX_RULE_DEPTH {
            return Err(format!(
                "More than {MAX_RULE_DEPTH} deep 'grammar' rules have been entered. To prevent Denial Of Service attacks, parsing has been cancelled."
            ));
        }
        Ok(())
    }

    fn leave(&mut self) {
        self.depth -= 1;
    }

    fn is_punct(&self, p: &str) -> bool {
        self.current.tok == Tok::Punct(p)
    }

    fn expect(&mut self, p: &str) -> Result<(), String> {
        if self.is_punct(p) {
            self.advance()?;
            Ok(())
        } else {
            Err(self.unexpected())
        }
    }

    fn name(&mut self) -> Result<&'a str, String> {
        match self.current.tok {
            Tok::Name(n) => {
                self.advance()?;
                Ok(n)
            }
            _ => Err(self.unexpected()),
        }
    }

    fn definition(&mut self) -> Result<Definition<'a>, String> {
        if self.is_punct("{") {
            let selection = self.selection_set()?;
            return Ok(Definition::Operation { kind: Kind::Query, name: None, selection });
        }
        // A description string may precede a type-system definition.
        if self.current.tok == Tok::Str {
            self.advance()?;
            return match self.current.tok {
                Tok::Name(n) if TYPE_SYSTEM.contains(&n) => self.skip_type_system(),
                _ => Err(self.unexpected()),
            };
        }
        let Tok::Name(keyword) = self.current.tok else { return Err(self.unexpected()) };
        let kind = match keyword {
            "query" => Kind::Query,
            "mutation" => Kind::Mutation,
            "subscription" => Kind::Subscription,
            "fragment" => {
                self.advance()?;
                let name = self.name()?;
                if name == "on" {
                    return Err(syntax("on", self.current.line, self.current.column));
                }
                self.keyword("on")?;
                self.name()?;
                self.directives()?;
                let selection = self.selection_set()?;
                return Ok(Definition::Fragment { name, selection });
            }
            k if TYPE_SYSTEM.contains(&k) => return self.skip_type_system(),
            _ => return Err(self.unexpected()),
        };
        self.advance()?;
        let name = match self.current.tok {
            Tok::Name(n) => {
                self.advance()?;
                Some(n)
            }
            _ => None,
        };
        if self.is_punct("(") {
            self.variable_definitions()?;
        }
        self.directives()?;
        let selection = self.selection_set()?;
        Ok(Definition::Operation { kind, name, selection })
    }

    fn keyword(&mut self, word: &str) -> Result<(), String> {
        match self.current.tok {
            Tok::Name(n) if n == word => {
                self.advance()?;
                Ok(())
            }
            _ => Err(self.unexpected()),
        }
    }

    /// Consumes a type-system definition without reading it: up to and including its first
    /// balanced `{ }` block, or up to the next definition keyword.
    fn skip_type_system(&mut self) -> Result<Definition<'a>, String> {
        let mut first = true;
        loop {
            match self.current.tok {
                Tok::Eof => return Ok(Definition::TypeSystem),
                Tok::Name(n) if !first && (EXECUTABLE.contains(&n) || TYPE_SYSTEM.contains(&n)) => {
                    return Ok(Definition::TypeSystem);
                }
                Tok::Name("extend") => {
                    self.advance()?;
                    // `extend type`: the keyword that follows belongs to this definition.
                    self.advance()?;
                    first = false;
                    continue;
                }
                Tok::Punct("{") => {
                    let mut depth = 0usize;
                    loop {
                        match self.current.tok {
                            Tok::Punct("{") => depth += 1,
                            Tok::Punct("}") => {
                                depth -= 1;
                                if depth == 0 {
                                    self.advance()?;
                                    return Ok(Definition::TypeSystem);
                                }
                            }
                            Tok::Eof => return Err(self.unexpected()),
                            _ => {}
                        }
                        self.advance()?;
                    }
                }
                _ => {
                    self.advance()?;
                }
            }
            first = false;
        }
    }

    fn variable_definitions(&mut self) -> Result<(), String> {
        self.expect("(")?;
        loop {
            self.expect("$")?;
            self.name()?;
            self.expect(":")?;
            self.type_reference()?;
            if self.is_punct("=") {
                self.advance()?;
                self.value(true)?;
            }
            self.directives()?;
            if self.is_punct(")") {
                self.advance()?;
                return Ok(());
            }
        }
    }

    fn type_reference(&mut self) -> Result<(), String> {
        self.enter()?;
        if self.is_punct("[") {
            self.advance()?;
            self.type_reference()?;
            self.expect("]")?;
        } else {
            self.name()?;
        }
        if self.is_punct("!") {
            self.advance()?;
        }
        self.leave();
        Ok(())
    }

    fn directives(&mut self) -> Result<(), String> {
        while self.is_punct("@") {
            self.advance()?;
            self.name()?;
            if self.is_punct("(") {
                self.arguments(false)?;
            }
        }
        Ok(())
    }

    fn arguments(&mut self, constant: bool) -> Result<(), String> {
        self.expect("(")?;
        loop {
            self.name()?;
            self.expect(":")?;
            self.value(constant)?;
            if self.is_punct(")") {
                self.advance()?;
                return Ok(());
            }
        }
    }

    fn value(&mut self, constant: bool) -> Result<(), String> {
        self.enter()?;
        match self.current.tok {
            Tok::Punct("$") if !constant => {
                self.advance()?;
                self.name()?;
            }
            Tok::Int | Tok::Float | Tok::Str | Tok::Name(_) => {
                self.advance()?;
            }
            Tok::Punct("[") => {
                self.advance()?;
                while !self.is_punct("]") {
                    self.value(constant)?;
                }
                self.advance()?;
            }
            Tok::Punct("{") => {
                self.advance()?;
                while !self.is_punct("}") {
                    self.name()?;
                    self.expect(":")?;
                    self.value(constant)?;
                }
                self.advance()?;
            }
            _ => return Err(self.unexpected()),
        }
        self.leave();
        Ok(())
    }

    fn selection_set(&mut self) -> Result<Vec<Selection<'a>>, String> {
        self.enter()?;
        self.expect("{")?;
        let mut selections = Vec::new();
        loop {
            selections.push(self.selection()?);
            if self.is_punct("}") {
                self.advance()?;
                break;
            }
        }
        self.leave();
        Ok(selections)
    }

    fn selection(&mut self) -> Result<Selection<'a>, String> {
        if self.is_punct("...") {
            self.advance()?;
            match self.current.tok {
                Tok::Name(n) if n != "on" => {
                    self.advance()?;
                    self.directives()?;
                    return Ok(Selection::Spread { name: n });
                }
                Tok::Name(_) => {
                    self.advance()?;
                    self.name()?;
                }
                _ => {}
            }
            self.directives()?;
            let selection = self.selection_set()?;
            return Ok(Selection::Inline { selection });
        }
        let first = self.name()?;
        let (alias, name) = if self.is_punct(":") {
            self.advance()?;
            (Some(first), self.name()?)
        } else {
            (None, first)
        };
        if self.is_punct("(") {
            self.arguments(false)?;
        }
        self.directives()?;
        let selection = if self.is_punct("{") { Some(self.selection_set()?) } else { None };
        Ok(Selection::Field { alias, name, selection })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_operations_and_fragments() {
        let doc = parse(
            "query Q($id: ID! = 1, $l: [Int!]) @x { a: viewer(id: $id, f: {k: [1, 2.5e3, \"s\", \"\"\"b\"\"\"]}) @skip(if: true) { login ...F ... on User { id } } } fragment F on User { name }",
        )
        .unwrap();
        assert_eq!(doc.len(), 2);
        assert!(matches!(doc[0], Definition::Operation { kind: Kind::Query, name: Some("Q"), .. }));
        assert!(matches!(doc[1], Definition::Fragment { name: "F", .. }));
    }

    #[test]
    fn refuses_what_does_not_parse() {
        for bad in
            ["{ viewer ", "miles davis", "", "{}", "query { a(b: ) }", "{ a } }", "\"unterminated", "{ a(x: 01) }"]
        {
            assert!(parse(bad).is_err(), "{bad}");
        }
        assert!(parse("{ viewer ").unwrap_err().contains("<EOF>"));
    }

    #[test]
    fn recognises_type_definitions_without_reading_them() {
        let doc = parse("type Query { viewer: String } query { a }").unwrap();
        assert!(matches!(doc[0], Definition::TypeSystem));
        assert!(matches!(doc[1], Definition::Operation { .. }));
        assert!(matches!(parse("extend type Query { a: Int }").unwrap()[0], Definition::TypeSystem));
        assert!(matches!(parse("scalar Date").unwrap()[0], Definition::TypeSystem));
    }

    #[test]
    fn stops_at_its_limits() {
        let deep = format!("{}{}", "{ a ".repeat(600), "}".repeat(600));
        assert!(parse(&deep).unwrap_err().contains("deep"));
        let wide = format!("{{ {} }}", "a ".repeat(MAX_TOKENS + 1));
        assert!(parse(&wide).unwrap_err().contains("tokens"));
    }
}
