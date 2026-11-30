//! KeyValues1 text format parser and serializer (AST-based) for `config.vdf` and `.acf` files.
//!
//! Hardened against stack-overflow DoS (`MAX_DEPTH`), zero `panic!`, zero `Vec<char>` allocation,
//! and lossless escaping/unescaping of quotes and backslashes.

use std::fmt::Write as FmtWrite;

pub const MAX_DEPTH: usize = 64;

#[derive(Debug, Clone, PartialEq)]
pub enum KvValue {
    String(String),
    Section(Vec<(String, KvValue)>),
}

impl KvValue {
    pub fn as_section(&self) -> Option<&[(String, KvValue)]> {
        match self {
            KvValue::Section(s) => Some(s),
            KvValue::String(_) => None,
        }
    }

    pub fn as_section_mut(&mut self) -> Option<&mut Vec<(String, KvValue)>> {
        match self {
            KvValue::Section(s) => Some(s),
            KvValue::String(_) => None,
        }
    }

    pub fn get_str(&self, key: &str) -> Option<&str> {
        if let KvValue::Section(items) = self {
            for (k, v) in items {
                if k.eq_ignore_ascii_case(key) {
                    if let KvValue::String(s) = v {
                        return Some(s);
                    }
                }
            }
        }
        None
    }

    pub fn get_section(&self, key: &str) -> Option<&KvValue> {
        if let KvValue::Section(items) = self {
            for (k, v) in items {
                if k.eq_ignore_ascii_case(key) && matches!(v, KvValue::Section(_)) {
                    return Some(v);
                }
            }
        }
        None
    }

    pub fn get_section_mut(&mut self, key: &str) -> Option<&mut KvValue> {
        if let KvValue::Section(items) = self {
            for (k, v) in items {
                if k.eq_ignore_ascii_case(key) && matches!(v, KvValue::Section(_)) {
                    return Some(v);
                }
            }
        }
        None
    }

    pub fn get_or_create_section(&mut self, key: &str) -> Result<&mut KvValue, KvError> {
        let KvValue::Section(items) = self else {
            return Err(KvError::NotASection(key.to_string()));
        };
        let pos = items
            .iter()
            .position(|(k, v)| k.eq_ignore_ascii_case(key) && matches!(v, KvValue::Section(_)));
        if let Some(idx) = pos {
            return Ok(&mut items[idx].1);
        }
        items.push((key.to_string(), KvValue::Section(Vec::new())));
        let last_idx = items.len() - 1;
        Ok(&mut items[last_idx].1)
    }

    pub fn set_str(&mut self, key: &str, value: &str) {
        if let KvValue::Section(items) = self {
            if let Some((_, v)) = items.iter_mut().find(|(k, _)| k.eq_ignore_ascii_case(key)) {
                *v = KvValue::String(value.to_string());
            } else {
                items.push((key.to_string(), KvValue::String(value.to_string())));
            }
        }
    }
}

#[derive(Debug, thiserror::Error)]
pub enum KvError {
    #[error("unexpected end of file")]
    UnexpectedEof,
    #[error("syntax error: {0}")]
    SyntaxError(String),
    #[error("nesting exceeds maximum depth ({0})")]
    MaxDepthExceeded(usize),
    #[error("expected section while looking up key '{0}'")]
    NotASection(String),
}

pub struct KeyValues {
    pub root: Vec<(String, KvValue)>,
}

impl KeyValues {
    pub fn parse(input: &str) -> Result<Self, KvError> {
        let tokens = tokenize(input)?;
        let mut idx = 0;
        let mut root = Vec::new();

        while idx < tokens.len() {
            let key = match &tokens[idx] {
                Token::Str(s) => s.clone(),
                Token::OpenBrace | Token::CloseBrace => {
                    return Err(KvError::SyntaxError("unexpected brace at root".into()));
                }
            };
            idx += 1;
            if idx >= tokens.len() {
                return Err(KvError::UnexpectedEof);
            }

            match &tokens[idx] {
                Token::OpenBrace => {
                    idx += 1;
                    let (sec, next_idx) = parse_section(&tokens, idx, 1)?;
                    root.push((key, KvValue::Section(sec)));
                    idx = next_idx;
                }
                Token::Str(val) => {
                    root.push((key, KvValue::String(val.clone())));
                    idx += 1;
                }
                Token::CloseBrace => {
                    return Err(KvError::SyntaxError("unexpected closing brace".into()));
                }
            }
        }

        Ok(KeyValues { root })
    }

    pub fn serialize(&self) -> String {
        let mut out = String::new();
        for (k, v) in &self.root {
            serialize_node(k, v, 0, &mut out);
        }
        out
    }
}

/// Escapes a KeyValues1 string for safe double-quoted output.
pub fn escape_kv_str(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for ch in s.chars() {
        match ch {
            '\\' => out.push_str(r"\\"),
            '"' => out.push_str(r#"\""#),
            '\n' => out.push_str(r"\n"),
            '\r' => {}
            '\t' => out.push_str(r"\t"),
            other => out.push(other),
        }
    }
    out
}

#[derive(Debug, PartialEq)]
enum Token {
    Str(String),
    OpenBrace,
    CloseBrace,
}

fn tokenize(input: &str) -> Result<Vec<Token>, KvError> {
    let mut tokens = Vec::new();
    let mut chars = input.chars().peekable();

    while let Some(&c) = chars.peek() {
        if c.is_whitespace() {
            chars.next();
            continue;
        }

        if c == '/' {
            let mut lookahead = chars.clone();
            lookahead.next();
            if lookahead.peek() == Some(&'/') {
                // Single-line comment
                for ch in chars.by_ref() {
                    if ch == '\n' || ch == '\r' {
                        break;
                    }
                }
                continue;
            }
        }

        if c == '{' {
            chars.next();
            tokens.push(Token::OpenBrace);
            continue;
        }

        if c == '}' {
            chars.next();
            tokens.push(Token::CloseBrace);
            continue;
        }

        if c == '"' {
            chars.next(); // consume opening quote
            let mut s = String::new();
            let mut escaped = false;
            let mut closed = false;
            for ch in chars.by_ref() {
                if escaped {
                    match ch {
                        'n' => s.push('\n'),
                        't' => s.push('\t'),
                        '\\' => s.push('\\'),
                        '"' => s.push('"'),
                        other => s.push(other),
                    }
                    escaped = false;
                } else if ch == '\\' {
                    escaped = true;
                } else if ch == '"' {
                    closed = true;
                    break;
                } else {
                    s.push(ch);
                }
            }
            if !closed {
                return Err(KvError::SyntaxError("unterminated quoted string".into()));
            }
            tokens.push(Token::Str(s));
            continue;
        }

        // Bare token
        let mut s = String::new();
        while let Some(&ch) = chars.peek() {
            if ch.is_whitespace() || ch == '{' || ch == '}' || ch == '"' {
                break;
            }
            s.push(ch);
            chars.next();
        }
        tokens.push(Token::Str(s));
    }

    Ok(tokens)
}

fn parse_section(
    tokens: &[Token],
    mut idx: usize,
    depth: usize,
) -> Result<(Vec<(String, KvValue)>, usize), KvError> {
    if depth > MAX_DEPTH {
        return Err(KvError::MaxDepthExceeded(MAX_DEPTH));
    }
    let mut items = Vec::new();

    while idx < tokens.len() {
        match &tokens[idx] {
            Token::CloseBrace => {
                return Ok((items, idx + 1));
            }
            Token::Str(key) => {
                let k = key.clone();
                idx += 1;
                if idx >= tokens.len() {
                    return Err(KvError::UnexpectedEof);
                }
                match &tokens[idx] {
                    Token::OpenBrace => {
                        idx += 1;
                        let (sec, next_idx) = parse_section(tokens, idx, depth + 1)?;
                        items.push((k, KvValue::Section(sec)));
                        idx = next_idx;
                    }
                    Token::Str(val) => {
                        items.push((k, KvValue::String(val.clone())));
                        idx += 1;
                    }
                    Token::CloseBrace => {
                        return Err(KvError::SyntaxError(
                            "unexpected closing brace as value".into(),
                        ));
                    }
                }
            }
            Token::OpenBrace => {
                return Err(KvError::SyntaxError(
                    "unexpected opening brace as key".into(),
                ));
            }
        }
    }

    Err(KvError::UnexpectedEof)
}

fn serialize_node(key: &str, val: &KvValue, indent: usize, out: &mut String) {
    let ind = "\t".repeat(indent);
    let esc_key = escape_kv_str(key);
    match val {
        KvValue::String(s) => {
            let esc_val = escape_kv_str(s);
            let _ = writeln!(out, "{ind}\"{esc_key}\"\t\t\"{esc_val}\"");
        }
        KvValue::Section(children) => {
            let _ = writeln!(out, "{ind}\"{esc_key}\"");
            let _ = writeln!(out, "{ind}{{");
            for (k, v) in children {
                serialize_node(k, v, indent + 1, out);
            }
            let _ = writeln!(out, "{ind}}}");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_and_serialize_preserves_escaped_quotes_and_backslashes() {
        let input = r#"
"AppState"
{
	"appid"		"400"
	"name"		"Portal \"Reloaded\" \\ Mac"
	"InstalledDepots"
	{
		"401"
		{
			"manifest"		"123456789"
		}
	}
}
"#;
        let kv = KeyValues::parse(input).expect("parse failed");
        assert_eq!(kv.root[0].1.get_str("name"), Some(r#"Portal "Reloaded" \ Mac"#));

        let serialized = kv.serialize();
        let reparsed = KeyValues::parse(&serialized).expect("reparse failed");
        assert_eq!(
            reparsed.root[0].1.get_str("name"),
            Some(r#"Portal "Reloaded" \ Mac"#)
        );
    }

    #[test]
    fn rejects_excessive_nesting_depth() {
        let mut s = String::new();
        for i in 0..=MAX_DEPTH + 4 {
            s.push_str(&format!("\"k{i}\" {{\n"));
        }
        for _ in 0..=MAX_DEPTH + 4 {
            s.push_str("}\n");
        }
        assert!(matches!(KeyValues::parse(&s), Err(KvError::MaxDepthExceeded(_))));
    }

    #[test]
    fn get_or_create_section_on_string_returns_error_not_panic() {
        let mut val = KvValue::String("not-a-section".into());
        assert!(matches!(
            val.get_or_create_section("sub"),
            Err(KvError::NotASection(_))
        ));
    }
}
