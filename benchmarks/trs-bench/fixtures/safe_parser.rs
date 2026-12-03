//! TRS-Bench L2 Rust verifier fixture: clean RFC-4180-style CSV record parser.
//! Zero-panic, allocation-minimal library module for fast rustc metadata and test verification.

use std::fmt;

/// Error returned when a CSV record violates RFC-4180 quoting rules.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CsvError {
    UnterminatedQuote { column: usize },
    UnexpectedCharacterAfterQuote { column: usize, found: char },
}

impl fmt::Display for CsvError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::UnterminatedQuote { column } => {
                write!(f, "unterminated quoted field starting at column {column}")
            }
            Self::UnexpectedCharacterAfterQuote { column, found } => {
                write!(
                    f,
                    "unexpected character '{found}' after closing quote at column {column}"
                )
            }
        }
    }
}

impl std::error::Error for CsvError {}

/// Parses a single CSV line with optional UTF-8 BOM stripping and RFC-4180 double-quote escaping.
pub fn parse_csv_line(raw_line: &str, delimiter: char) -> Result<Vec<String>, CsvError> {
    let line = raw_line
        .strip_prefix('\u{feff}')
        .unwrap_or(raw_line)
        .trim_end_matches(['\r', '\n']);

    if line.is_empty() {
        return Ok(Vec::new());
    }

    let mut fields = Vec::new();
    let mut current = String::new();
    let mut chars = line.chars().enumerate().peekable();
    let mut in_quotes = false;
    let mut quote_start_col = 0;

    while let Some((col, ch)) = chars.next() {
        if in_quotes {
            if ch == '"' {
                if let Some(&(_, '"')) = chars.peek() {
                    let _ = chars.next();
                    current.push('"');
                } else {
                    in_quotes = false;
                    if let Some(&(next_col, next_ch)) = chars.peek() {
                        if next_ch != delimiter {
                            return Err(CsvError::UnexpectedCharacterAfterQuote {
                                column: next_col,
                                found: next_ch,
                            });
                        }
                    }
                }
            } else {
                current.push(ch);
            }
        } else if ch == delimiter {
            fields.push(std::mem::take(&mut current));
        } else if ch == '"' && current.is_empty() {
            in_quotes = true;
            quote_start_col = col;
        } else {
            current.push(ch);
        }
    }

    if in_quotes {
        return Err(CsvError::UnterminatedQuote {
            column: quote_start_col,
        });
    }

    fields.push(current);
    Ok(fields)
}

#[cfg(test)]
mod tests {
    use super::{CsvError, parse_csv_line};

    #[test]
    fn parses_plain_and_quoted_fields() -> Result<(), CsvError> {
        let parsed = parse_csv_line("alpha,\"beta,gamma\",\"quote \"\"inside\"\"\"", ',')?;
        assert_eq!(parsed, vec!["alpha", "beta,gamma", "quote \"inside\""]);
        Ok(())
    }

    #[test]
    fn strips_leading_utf8_bom() -> Result<(), CsvError> {
        let parsed = parse_csv_line("\u{feff}id,name\r\n", ',')?;
        assert_eq!(parsed, vec!["id", "name"]);
        Ok(())
    }

    #[test]
    fn rejects_unterminated_quote() {
        let err = parse_csv_line("ok,\"unterminated", ',');
        assert_eq!(err, Err(CsvError::UnterminatedQuote { column: 3 }));
    }
}
