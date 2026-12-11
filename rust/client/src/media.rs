//! Media types and media ranges, as RFC 9110 section 8.3.1 writes them.
use crate::{Diagnostic, diagnostics::Code, prepare::token};
use std::fmt;

/// A media type, or a media range such as `text/*`, read from one field value or key.
///
/// Type, subtype and parameter names are lowercase, and so is a `charset` value. Quoted
/// parameter values are unquoted, and parameters are ordered by name, so two spellings of
/// one media type are equal. It displays in that spelling, quoting a value only when a
/// token cannot hold it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MediaType {
    pub(crate) essence: String,
    parameters: Vec<(String, String)>,
}
impl MediaType {
    /// Read `type "/" subtype *( OWS ";" OWS [ parameter ] )`. `*` is a character a type or
    /// subtype can hold, so ranges are read too. `None` for any other text, a list of media
    /// types included.
    pub fn parse(text: &str) -> Option<Self> {
        let is_token = |text: &str| !text.is_empty() && text.bytes().all(token);
        let (essence, mut rest) = text.split_once(';').unwrap_or((text, ""));
        let essence = essence.trim_end_matches([' ', '\t']);
        let (top_level, subtype) = essence.split_once('/')?;
        if !is_token(top_level) || !is_token(subtype) {
            return None;
        }
        let mut parameters = Vec::new();
        loop {
            rest = rest.trim_start_matches([' ', '\t', ';']);
            if rest.is_empty() {
                break;
            }
            let (name, after) = rest.split_once('=')?;
            let mut value = String::new();
            if let Some(quoted) = after.strip_prefix('"') {
                let mut chars = quoted.char_indices();
                loop {
                    let (at, c) = chars.next()?;
                    let c = match c {
                        '"' => {
                            rest = &quoted[at + 1..];
                            break;
                        }
                        '\\' => chars.next()?.1,
                        c => c,
                    };
                    value.push(c);
                }
            } else {
                let end = after.bytes().position(|b| !token(b)).unwrap_or(after.len());
                value.push_str(&after[..end]);
                rest = &after[end..];
                if end == 0 {
                    return None;
                }
            }
            rest = rest.trim_start_matches([' ', '\t']);
            if !rest.is_empty() && !rest.starts_with(';') {
                return None;
            }
            parameters.push((name.to_owned(), value));
        }
        Self::new(essence.to_ascii_lowercase(), parameters)
    }
    fn new(essence: String, mut parameters: Vec<(String, String)>) -> Option<Self> {
        for (name, value) in &mut parameters {
            // RFC 9110 section 5.6.4 allows no control character but a tab.
            if name.is_empty()
                || !name.bytes().all(token)
                || value.chars().any(|c| c.is_ascii_control() && c != '\t')
            {
                return None;
            }
            name.make_ascii_lowercase();
            if name == "charset" {
                value.make_ascii_lowercase();
            }
        }
        parameters.sort_by(|a, b| a.0.cmp(&b.0));
        Some(Self {
            essence,
            parameters,
        })
    }
    /// The same type and subtype with these parameters, spelled as [`Self::parse`] spells
    /// them. `None` when a media type cannot hold one of them.
    pub fn with_parameters<'a>(
        &self,
        parameters: impl IntoIterator<Item = (&'a str, &'a str)>,
    ) -> Option<Self> {
        let parameters = parameters.into_iter();
        Self::new(
            self.essence.clone(),
            parameters.map(|(n, v)| (n.into(), v.into())).collect(),
        )
    }
    /// The type and subtype, without parameters.
    pub fn essence(&self) -> &str {
        &self.essence
    }
    /// The type before the slash.
    pub fn top_level(&self) -> &str {
        self.essence.split_once('/').map_or("", |(ty, _)| ty)
    }
    /// The subtype, with any suffix.
    pub fn subtype(&self) -> &str {
        self.essence.split_once('/').map_or("", |(_, sub)| sub)
    }
    /// Every parameter by name, a repeated name's in the order written.
    pub fn parameters(&self) -> impl Iterator<Item = (&str, &str)> {
        self.parameters.iter().map(|(n, v)| (&**n, &**v))
    }
    /// The first value of the parameter with this lowercase name.
    pub fn parameter(&self, name: &str) -> Option<&str> {
        let at = self.parameters.partition_point(|(n, _)| &**n < name);
        let (found, value) = self.parameters.get(at)?;
        (found == name).then_some(value)
    }
    /// Whether a parameter name occurs more than once.
    pub fn repeats_a_parameter(&self) -> bool {
        self.parameters
            .windows(2)
            .any(|pair| pair[0].0 == pair[1].0)
    }
    /// Whether content of this type is JSON: `application/json`, `text/json`, or, under any
    /// top-level type, a subtype with the `+json` suffix (RFC 6839 section 3.1).
    pub fn is_json(&self) -> bool {
        matches!(&*self.essence, "application/json" | "text/json")
            || self.essence.ends_with("+json")
    }
}
impl fmt::Display for MediaType {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.essence)?;
        for (name, value) in &self.parameters {
            if !value.is_empty() && value.bytes().all(token) {
                write!(f, "; {name}={value}")?;
            } else {
                let value = value.replace('\\', "\\\\").replace('"', "\\\"");
                write!(f, "; {name}=\"{value}\"")?;
            }
        }
        Ok(())
    }
}
/// A media type this client can send or match: no parameter name is repeated, and `*` is
/// nowhere but, when `ranges` are allowed, in `*/*`, `type/*` and `type/*+suffix`.
pub(crate) fn parse_media(s: &str, ranges: bool) -> Result<MediaType, Diagnostic> {
    MediaType::parse(s.trim_matches([' ', '\t']))
        .filter(|media| {
            let (ty, sub) = (media.top_level(), media.subtype());
            let range = media.essence == "*/*"
                || !ty.contains('*')
                    && sub.strip_prefix('*').is_some_and(|suffix| {
                        suffix.is_empty()
                            || suffix.starts_with('+') && suffix.len() > 1 && !suffix.contains('*')
                    });
            !media.repeats_a_parameter() && (!media.essence.contains('*') || ranges && range)
        })
        .ok_or_else(|| Diagnostic::new(Code::InvalidMedia))
}
/// How specifically a key names a selected type, whatever its parameters.
pub(crate) fn specificity(key: &MediaType, selected: &MediaType) -> Option<u8> {
    let sub = key.subtype();
    Some(match sub.strip_prefix('*') {
        Some(_) if key.essence == "*/*" => 0,
        _ if key.top_level() != selected.top_level() => return None,
        Some("") => 1,
        _ if sub == selected.subtype() => 3,
        Some(suffix) if selected.subtype().ends_with(suffix) => 2,
        _ => return None,
    })
}
pub(crate) fn media_matches(key: &MediaType, selected: &MediaType) -> Option<(u8, usize)> {
    key.parameters()
        .all(|(name, value)| selected.parameter(name) == Some(value))
        .then_some((specificity(key, selected)?, key.parameters.len()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn media_types_parse_as_one_type_with_parameters() {
        for (value, read) in [
            ("application/json", Some("application/json")),
            (
                "Text/Plain;Charset=UTF-8",
                Some("text/plain; charset=utf-8"),
            ),
            (
                "text/plain ; charset=\"u\\tf-8\"",
                Some("text/plain; charset=utf-8"),
            ),
            (
                "a/b;z=\"\u{e9} \\\"\\\\\";Y=V",
                Some("a/b; y=V; z=\"\u{e9} \\\"\\\\\""),
            ),
            ("a/b; p=\"\"", Some("a/b; p=\"\"")),
            ("text/plain;", Some("text/plain")),
            ("text/plain; ;a=b \t", Some("text/plain; a=b")),
            (
                "text/plain; charset=b; charset=a",
                Some("text/plain; charset=b; charset=a"),
            ),
            ("*/*", Some("*/*")),
            ("*/json", Some("*/json")),
            ("text/plain, application/json", None),
            ("text/plain; charset", None),
            ("text/plain; charset=", None),
            ("text/plain; charset=\"open", None),
            ("text/plain; a=\"line\n\"", None),
            ("text /plain", None),
            (" text/plain", None),
            ("text/", None),
            ("/plain", None),
            ("text", None),
            ("", None),
            ("text/plain; a=b c", None),
            ("text/plain\r\n", None),
        ] {
            let media = MediaType::parse(value);
            assert_eq!(media.map(|m| m.to_string()).as_deref(), read, "{value}");
        }
        let media = MediaType::parse("text/plain; charset=b; charset=a; a=c").unwrap();
        assert!(media.repeats_a_parameter());
        assert_eq!(media.parameter("charset"), Some("b"));
        assert_eq!(media.parameter("b"), None);
    }

    #[test]
    fn supplied_parameters_are_read_as_the_parser_reads_them() {
        let plain = MediaType::parse("text/plain; a=b").unwrap();
        let with = |parameters: &[(&str, &str)]| plain.with_parameters(parameters.iter().copied());
        let media = with(&[("Z", "a \"b\""), ("charset", "UTF-8")]).unwrap();
        assert_eq!(
            media.to_string(),
            r#"text/plain; charset=utf-8; z="a \"b\"""#
        );
        assert_eq!(MediaType::parse(&media.to_string()), Some(media));
        assert_eq!(with(&[]).unwrap().to_string(), "text/plain");
        for parameter in [("a b", "c"), ("", "c"), ("a;b", "c"), ("a", "line\n")] {
            assert_eq!(with(&[parameter]), None, "{parameter:?}");
        }
    }

    #[test]
    fn suffix_ranges_rank_between_exact_subtypes_and_wildcards() {
        let selected = parse_media("application/vnd.example+json; profile=example", false).unwrap();
        let ranks = [
            "*/*; profile=example",
            "application/*; profile=example",
            "Application/*+JSON",
            "application/*+json; profile=example",
            "application/vnd.example+json",
        ]
        .map(|key| media_matches(&parse_media(key, true).unwrap(), &selected).unwrap());
        assert!(ranks.windows(2).all(|pair| pair[0] < pair[1]), "{ranks:?}");
    }

    #[test]
    fn suffix_range_requires_a_concrete_type_and_a_nonempty_suffix() {
        let key = "application/*+xml";
        assert!(parse_media(key, true).is_ok());
        assert!(parse_media(key, false).is_err());
        for key in [
            "*/*+xml",
            "application/*+",
            "application/*+x*l",
            "application/x*+xml",
        ] {
            assert!(parse_media(key, true).is_err(), "{key}");
        }
    }
}
