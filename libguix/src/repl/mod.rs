//! Long-lived `guix repl -t machine` actor. Requests serialise through
//! a single in-flight slot — see NOTES.md.

pub(crate) mod actor;
pub(crate) mod framer;
pub(crate) mod op;

pub use actor::Repl;

/// Scheme string literal, quotes included.
pub(crate) fn scheme_string(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('"');
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scheme_string_escapes_backslash_and_quote() {
        assert_eq!(scheme_string("hello"), r#""hello""#);
        assert_eq!(scheme_string("a\"b"), r#""a\"b""#);
        assert_eq!(scheme_string("a\\b"), r#""a\\b""#);
        assert_eq!(scheme_string("a\\b\"c"), r#""a\\b\"c""#);
    }
}
