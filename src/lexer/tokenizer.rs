use super::{
    cursor::Cursor,
    error::{Error, ErrorKind},
    types::{Span, Token, TokenKind},
};

/// Convenience entry used by the lexer tests (offset base 0). The compiler
/// proper goes through `tokenize_at` so it can position multiple files.
#[cfg(test)]
pub fn tokenize(src: &str) -> Result<Vec<Token>, Error> {
    tokenize_at(src, 0)
}

/// Tokenizes `src`, treating its first byte as global offset `base`. This keeps
/// `Position::offset` unique across files so the multi-file source map can map
/// an offset back to its file. Line/column stay relative to this file.
pub fn tokenize_at(src: &str, base: usize) -> Result<Vec<Token>, Error> {
    let mut tokens = Vec::new();
    let mut cursor = Cursor::new(src, base);

    while let Some(ch) = cursor.peek() {
        match ch {
            ' ' | '\t' | '\r' => {
                cursor.bump();
            }
            '\n' => {
                cursor.bump();
            }
            ';' => {
                tokens.push(cursor.single(TokenKind::Semicolon));
            }
            ',' => {
                tokens.push(cursor.single(TokenKind::Comma));
            }
            ':' => {
                tokens.push(cursor.single(TokenKind::Colon));
            }
            '{' => {
                tokens.push(cursor.single(TokenKind::LeftBrace));
            }
            '}' => {
                tokens.push(cursor.single(TokenKind::RightBrace));
            }
            '(' => {
                tokens.push(cursor.single(TokenKind::LeftParen));
            }
            ')' => {
                tokens.push(cursor.single(TokenKind::RightParen));
            }
            '[' => {
                tokens.push(cursor.single(TokenKind::LeftBracket));
            }
            ']' => {
                tokens.push(cursor.single(TokenKind::RightBracket));
            }
            '=' => match cursor.peek_second() {
                Some('=') => tokens.push(cursor.double(TokenKind::EqualEqual)),
                _ => tokens.push(cursor.single(TokenKind::Equal)),
            },
            '-' => match cursor.peek_second() {
                Some('=') => tokens.push(cursor.double(TokenKind::MinusEqual)),
                _ => tokens.push(cursor.single(TokenKind::Minus)),
            },
            '+' => match cursor.peek_second() {
                Some('=') => tokens.push(cursor.double(TokenKind::PlusEqual)),
                _ => tokens.push(cursor.single(TokenKind::Plus)),
            },
            '*' => match cursor.peek_second() {
                Some('=') => tokens.push(cursor.double(TokenKind::StarEqual)),
                _ => tokens.push(cursor.single(TokenKind::Star)),
            },
            '/' => match cursor.peek_second() {
                Some('/') => cursor.line_comment(),
                Some('*') => cursor.block_comment()?,
                Some('=') => tokens.push(cursor.double(TokenKind::SlashEqual)),
                _ => tokens.push(cursor.single(TokenKind::Slash)),
            },
            '%' => match cursor.peek_second() {
                Some('=') => tokens.push(cursor.double(TokenKind::PercentEqual)),
                _ => tokens.push(cursor.single(TokenKind::Percent)),
            },
            '^' => match cursor.peek_second() {
                Some('=') => tokens.push(cursor.double(TokenKind::CaretEqual)),
                _ => tokens.push(cursor.single(TokenKind::Caret)),
            },
            '$' => {
                tokens.push(cursor.single(TokenKind::Dollar));
            }
            '#' => {
                tokens.push(cursor.single(TokenKind::Hash));
            }
            '@' => {
                tokens.push(cursor.single(TokenKind::At));
            }
            '!' => match cursor.peek_second() {
                Some('=') => tokens.push(cursor.double(TokenKind::NotEqual)),
                _ => tokens.push(cursor.single(TokenKind::Not)),
            },
            '<' => match (cursor.peek_second(), cursor.peek_nth(2)) {
                (Some('<'), Some('=')) => tokens.push(cursor.triple(TokenKind::ShiftLeftEqual)),
                (Some('='), _) => tokens.push(cursor.double(TokenKind::LessEqual)),
                (Some('<'), _) => tokens.push(cursor.double(TokenKind::ShiftLeft)),
                _ => tokens.push(cursor.single(TokenKind::LessThan)),
            },
            '>' => match (cursor.peek_second(), cursor.peek_nth(2)) {
                (Some('>'), Some('=')) => tokens.push(cursor.triple(TokenKind::ShiftRightEqual)),
                (Some('='), _) => tokens.push(cursor.double(TokenKind::GreaterEqual)),
                (Some('>'), _) => tokens.push(cursor.double(TokenKind::ShiftRight)),
                _ => tokens.push(cursor.single(TokenKind::GreaterThan)),
            },
            '&' => match cursor.peek_second() {
                Some('&') => tokens.push(cursor.double(TokenKind::AmpAmp)),
                Some('=') => tokens.push(cursor.double(TokenKind::AmpEqual)),
                _ => tokens.push(cursor.single(TokenKind::Ampersand)),
            },
            '|' => match cursor.peek_second() {
                Some('|') => tokens.push(cursor.double(TokenKind::PipePipe)),
                Some('>') => tokens.push(cursor.double(TokenKind::PipeArrow)),
                Some('=') => tokens.push(cursor.double(TokenKind::PipeEqual)),
                _ => tokens.push(cursor.single(TokenKind::Pipe)),
            },
            '"' => {
                let tok = cursor.string()?;
                tokens.push(tok);
            }
            '\'' => {
                let tok = cursor.char_literal()?;
                tokens.push(tok);
            }
            'a'..='z' | 'A'..='Z' | '_' => {
                tokens.push(cursor.identifier_or_keyword());
            }
            ch if ch.is_ascii_digit()
                || (ch == '.'
                    && matches!(cursor.peek_second(), Some(ch) if ch.is_ascii_digit())
                    && !matches!(
                        tokens.last().map(|t| &t.kind),
                        Some(
                            TokenKind::Identifier(_)
                                | TokenKind::Literal(_)
                                | TokenKind::RightParen
                                | TokenKind::RightBracket
                        )
                    )) =>
            {
                // After a `.` we're parsing a tuple-field index (`t.0`), so
                // stop at integer — don't roll the trailing `.<digit>` of
                // `t.0.1` into a single float literal.
                let integer_only = matches!(tokens.last().map(|t| &t.kind), Some(TokenKind::Dot));
                let tok = cursor.number(integer_only)?;
                tokens.push(tok);
            }
            '.' => {
                // `...` (variadic marker — only meaningful in `extern` params).
                if cursor.peek_second() == Some('.')
                    && cursor.peek_nth(2) == Some('.')
                {
                    let start = cursor.position();
                    cursor.bump();
                    cursor.bump();
                    cursor.bump();
                    let end = cursor.position();
                    tokens.push(Token {
                        kind: TokenKind::Ellipsis,
                        span: Span { start, end },
                    });
                } else {
                    tokens.push(cursor.single(TokenKind::Dot));
                }
            }
            _ => {
                let start = cursor.position();
                cursor.bump();
                let end = cursor.position();

                return Err(Error {
                    kind: ErrorKind::UnexpectedChar(ch),
                    span: Span { start, end },
                });
            }
        }
    }

    let position = cursor.position();

    tokens.push(Token {
        kind: TokenKind::Eof,
        span: Span {
            start: position,
            end: position,
        },
    });

    Ok(tokens)
}
