//! Private logical atoms shared by parameters and named form encodings.
//! Framing stays distinct from data; no public template/wire escape API.
use crate::Diagnostic;
use crate::diagnostics::{Code, DiagnosticReason};
use crate::exact::{Value, ValueKind};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Style {
    Simple,
    Form,
    DeepObject,
    Label,
    Matrix,
    SpaceDelimited,
    PipeDelimited,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Config {
    pub style: Style,
    pub explode: bool,
    pub reserved: bool,
    pub multipart: bool,
}
impl Config {
    pub fn protected(self, value: &Value) -> Protection {
        let collection = matches!(value.kind(), ValueKind::Array | ValueKind::Object);
        match self.style {
            Style::Matrix if collection && !self.explode => Protection::MatrixComma,
            Style::Matrix => Protection::Matrix,
            Style::SpaceDelimited | Style::PipeDelimited => Protection::None,
            Style::Label if self.explode && value.kind() == ValueKind::Object => Protection::Equals,
            _ if collection && (self.style == Style::Simple || !self.explode) => Protection::Comma,
            _ => Protection::None,
        }
    }
}
#[derive(Clone, Copy)]
pub(crate) enum ContentCodec {
    Json,
    Text,
}
#[derive(Clone, Copy)]
pub(crate) enum Name<'a> {
    Plain(&'a str),
    Deep(&'a str, &'a str),
}
impl<'a> Name<'a> {
    pub fn pieces(self) -> [&'a str; 4] {
        match self {
            Self::Plain(s) => [s, "", "", ""],
            Self::Deep(a, b) => [a, "[", b, "]"],
        }
    }
    pub fn len(self) -> usize {
        self.pieces()
            .iter()
            .fold(0usize, |n, s| n.saturating_add(s.len()))
    }
}
pub(crate) enum Atom<'a> {
    Scalar(&'a Value),
    Json(&'a Value),
    Key(&'a str),
    Separator(&'static [u8]),
    Delimiter(&'static [u8]),
}
pub(crate) type Emit<'a> = dyn FnMut(Event<'_>) -> Result<(), Diagnostic> + 'a;
pub(crate) enum Event<'a> {
    Check,
    Begin(Name<'a>),
    Atom(Atom<'a>),
    End,
}
pub(crate) fn bytes(v: &Value) -> Result<&[u8], Diagnostic> {
    match v.kind() {
        ValueKind::String => Ok(v.as_str().unwrap().as_bytes()),
        ValueKind::Number | ValueKind::Boolean => Ok(v.raw().as_bytes()),
        _ => Err(v
            .error(Code::UnsupportedValue)
            .reasoned(DiagnosticReason::UnsupportedStyleValue)),
    }
}
fn combination(source: &Value) -> Diagnostic {
    source
        .error(Code::UnsupportedParameter)
        .reasoned(DiagnosticReason::UnsupportedStyleCombination)
}
/// Walk only flat logical data. Callbacks admit each atom before storing it.
/// An empty collection emits nothing. Preparation leaves an undefined parameter value
/// out before walking it.
pub(crate) fn walk(
    v: &Value,
    name: &str,
    cfg: Config,
    source: &Value,
    emit: &mut Emit<'_>,
) -> Result<(), Diagnostic> {
    emit(Event::Check)?;
    if cfg.style == Style::DeepObject {
        if !cfg.explode {
            return Err(combination(source));
        }
        for chunk in name.as_bytes().chunks(4096) {
            emit(Event::Check)?;
            if chunk.iter().any(|b| matches!(b, b'[' | b']')) {
                return Err(source
                    .error(Code::UnsupportedParameter)
                    .reasoned(DiagnosticReason::AmbiguousStyleDelimiter));
            }
        }
    }
    let delimiter = match cfg.style {
        Style::SpaceDelimited => Some(b' '),
        Style::PipeDelimited => Some(b'|'),
        Style::Form
            if cfg.multipart
                && !cfg.explode
                && matches!(v.kind(), ValueKind::Object | ValueKind::Array) =>
        {
            Some(b',')
        }
        _ => None,
    };
    if delimiter.is_some() {
        if cfg.explode {
            return Err(combination(source));
        }
        if !matches!(v.kind(), ValueKind::Array | ValueKind::Object) {
            return Err(v
                .error(Code::UnsupportedValue)
                .reasoned(DiagnosticReason::UnsupportedStyleValue));
        }
    }
    let expanded = matches!(cfg.style, Style::Form | Style::DeepObject) && cfg.explode;
    if crate::array_format::undefined(v, cfg.style) {
        // RFC 6570 §2.3 calls an empty collection undefined, and §3.2.1 leaves it out.
        return Ok(());
    }
    if matches!(cfg.style, Style::Label | Style::Matrix) {
        return walk_path(v, name, cfg, emit);
    }
    let separator = match cfg.style {
        Style::SpaceDelimited => b" ".as_slice(),
        Style::PipeDelimited => b"|".as_slice(),
        _ => b",".as_slice(),
    };
    if !expanded || !matches!(v.kind(), ValueKind::Array | ValueKind::Object) {
        emit(Event::Begin(Name::Plain(name)))?;
    }
    match v.kind() {
        ValueKind::Array => {
            for (i, value) in v
                .elements()
                .unwrap()
                .filter(|value| value.kind() != ValueKind::Null)
                .enumerate()
            {
                bytes(&value)?;
                if let Some(delimiter) = delimiter {
                    check_delimiter(bytes(&value)?, delimiter, cfg.reserved, &value, emit)?;
                }
                if expanded {
                    emit(Event::Begin(Name::Plain(name)))?;
                } else if i != 0 {
                    emit(Event::Atom(Atom::Delimiter(separator)))?;
                }
                emit(Event::Atom(Atom::Scalar(&value)))?;
                if expanded {
                    emit(Event::End)?;
                }
            }
        }
        ValueKind::Object => {
            for (i, (key, value)) in crate::array_format::members(v)
                .into_iter()
                .filter(|(_, value)| {
                    cfg.style == Style::DeepObject || value.kind() != ValueKind::Null
                })
                .enumerate()
            {
                bytes(&value)?;
                if let Some(delimiter) = delimiter {
                    check_delimiter(key.as_bytes(), delimiter, false, &value, emit)?;
                    check_delimiter(bytes(&value)?, delimiter, cfg.reserved, &value, emit)?;
                }
                if cfg.style == Style::DeepObject {
                    for chunk in key.as_bytes().chunks(4096) {
                        emit(Event::Check)?;
                        if chunk.iter().any(|b| matches!(b, b'[' | b']')) {
                            return Err(value
                                .error(Code::UnsupportedValue)
                                .reasoned(DiagnosticReason::AmbiguousStyleDelimiter));
                        }
                    }
                }
                if expanded {
                    emit(Event::Begin(if cfg.style == Style::DeepObject {
                        Name::Deep(name, key)
                    } else {
                        Name::Plain(key)
                    }))?;
                } else {
                    if i != 0 {
                        emit(Event::Atom(Atom::Delimiter(separator)))?;
                    }
                    emit(Event::Atom(Atom::Key(key)))?;
                    if cfg.explode {
                        emit(Event::Atom(Atom::Separator(b"=")))?;
                    } else {
                        emit(Event::Atom(Atom::Delimiter(separator)))?;
                    }
                }
                emit(Event::Atom(Atom::Scalar(&value)))?;
                if expanded {
                    emit(Event::End)?;
                }
            }
        }
        _ => {
            bytes(v)?;
            emit(Event::Atom(Atom::Scalar(v)))?;
        }
    }
    if !expanded || !matches!(v.kind(), ValueKind::Array | ValueKind::Object) {
        emit(Event::End)?;
    }
    Ok(())
}
fn check_delimiter(
    data: &[u8],
    delimiter: u8,
    preserved_triplets: bool,
    value: &Value,
    emit: &mut Emit<'_>,
) -> Result<(), Diagnostic> {
    let encoded = match delimiter {
        b' ' => b"20",
        b'|' => b"7c",
        _ => b"..",
    };
    for (i, b) in data.iter().copied().enumerate() {
        if i % 4096 == 0 {
            emit(Event::Check)?;
        }
        if b == delimiter
            || preserved_triplets
                && b == b'%'
                && data.get(i + 1) == Some(&encoded[0])
                && data
                    .get(i + 2)
                    .is_some_and(|b| b.to_ascii_lowercase() == encoded[1])
        {
            return Err(value
                .error(Code::UnsupportedValue)
                .reasoned(DiagnosticReason::AmbiguousStyleDelimiter));
        }
    }
    Ok(())
}
fn walk_path(v: &Value, name: &str, cfg: Config, emit: &mut Emit<'_>) -> Result<(), Diagnostic> {
    let matrix = cfg.style == Style::Matrix;
    emit(Event::Begin(Name::Plain(name)))?;
    if !matrix {
        emit(Event::Atom(Atom::Separator(b".")))?;
    }
    if matrix && !cfg.explode {
        emit(Event::Atom(Atom::Separator(b";")))?;
        emit(Event::Atom(Atom::Key(name)))?;
        if matches!(v.kind(), ValueKind::Array | ValueKind::Object) || !bytes(v)?.is_empty() {
            emit(Event::Atom(Atom::Separator(b"=")))?;
        }
    }
    match v.kind() {
        ValueKind::Array => {
            for (i, value) in v
                .elements()
                .unwrap()
                .filter(|value| value.kind() != ValueKind::Null)
                .enumerate()
            {
                let data = bytes(&value)?;
                if !matrix && cfg.explode {
                    check_delimiter(data, b'.', false, &value, emit)?;
                }
                if matrix && cfg.explode {
                    emit(Event::Atom(Atom::Separator(b";")))?;
                    emit(Event::Atom(Atom::Key(name)))?;
                    if !data.is_empty() {
                        emit(Event::Atom(Atom::Separator(b"=")))?;
                    }
                } else if i != 0 {
                    emit(Event::Atom(Atom::Separator(if cfg.explode {
                        b"."
                    } else {
                        b","
                    })))?;
                }
                emit(Event::Atom(Atom::Scalar(&value)))?;
            }
        }
        ValueKind::Object => {
            for (i, (key, value)) in crate::array_format::members(v)
                .into_iter()
                .filter(|(_, value)| value.kind() != ValueKind::Null)
                .enumerate()
            {
                let data = bytes(&value)?;
                if !matrix && cfg.explode {
                    check_delimiter(key.as_bytes(), b'.', false, &value, emit)?;
                    check_delimiter(data, b'.', false, &value, emit)?;
                }
                if matrix && cfg.explode {
                    emit(Event::Atom(Atom::Separator(b";")))?;
                } else if i != 0 {
                    emit(Event::Atom(Atom::Separator(if cfg.explode {
                        b"."
                    } else {
                        b","
                    })))?;
                }
                emit(Event::Atom(Atom::Key(key)))?;
                if !cfg.explode || !matrix || !data.is_empty() {
                    emit(Event::Atom(Atom::Separator(if cfg.explode {
                        b"="
                    } else {
                        b","
                    })))?;
                }
                emit(Event::Atom(Atom::Scalar(&value)))?;
            }
        }
        _ => {
            let data = bytes(v)?;
            if matrix && cfg.explode {
                emit(Event::Atom(Atom::Separator(b";")))?;
                emit(Event::Atom(Atom::Key(name)))?;
                if !data.is_empty() {
                    emit(Event::Atom(Atom::Separator(b"=")))?;
                }
            }
            emit(Event::Atom(Atom::Scalar(v)))?;
        }
    }
    emit(Event::End)
}
pub(crate) fn walk_content(
    value: &Value,
    name: &str,
    codec: ContentCodec,
    emit: &mut Emit<'_>,
) -> Result<(), Diagnostic> {
    emit(Event::Check)?;
    let atom = match codec {
        ContentCodec::Json => Atom::Json(value),
        ContentCodec::Text => {
            bytes(value)?;
            Atom::Scalar(value)
        }
    };
    emit(Event::Begin(Name::Plain(name)))?;
    emit(Event::Atom(atom))?;
    emit(Event::End)
}
#[derive(Clone, Copy)]
pub(crate) enum Protection {
    None,
    Comma,
    Equals,
    Matrix,
    MatrixComma,
}
impl Protection {
    fn contains(self, byte: &u8) -> bool {
        match self {
            Self::None => false,
            Self::Comma => *byte == b',',
            Self::Equals => *byte == b'=',
            Self::Matrix => matches!(byte, b';' | b'='),
            Self::MatrixComma => matches!(byte, b',' | b';' | b'='),
        }
    }
}
#[derive(Clone, Copy)]
pub(crate) enum Escape {
    Literal,
    FormContent,
    Style {
        reserved: bool,
        path: bool,
        cookie: bool,
        protected: Protection,
    },
}
impl Escape {
    pub fn delimiter(self, bytes: &[u8]) -> Self {
        if matches!(bytes, b" " | b"|") {
            self.name()
        } else {
            Self::Literal
        }
    }
    pub fn name(self) -> Self {
        match self {
            Self::Style { path, cookie, .. } => Self::Style {
                reserved: false,
                path,
                cookie,
                protected: Protection::None,
            },
            other => other,
        }
    }
}
/// Bounded stack chunks; triples are recognized on input, never decoded or
/// re-escaped after construction. The sink performs admission and cancellation.
pub(crate) fn encode(
    bytes: &[u8],
    mode: Escape,
    put: &mut dyn FnMut(&[u8]) -> Result<(), Diagnostic>,
) -> Result<(), Diagnostic> {
    encode_to(bytes, mode, put)
}

pub(crate) fn encode_to<E>(
    bytes: &[u8],
    mode: Escape,
    put: &mut dyn FnMut(&[u8]) -> Result<(), E>,
) -> Result<(), E> {
    if matches!(mode, Escape::Literal) {
        for chunk in bytes.chunks(4096) {
            put(chunk)?;
        }
        return Ok(());
    }
    const HEX: &[u8] = b"0123456789ABCDEF";
    let mut buf = [0u8; 3072];
    let mut len = 0;
    let mut i = 0;
    while i < bytes.len() {
        if len > buf.len() - 3 {
            put(&buf[..len])?;
            len = 0;
        }
        let b = bytes[i];
        let (plain, space, triples) = match mode {
            Escape::FormContent => (
                b.is_ascii_alphanumeric() || b"*-._".contains(&b),
                b == b' ',
                false,
            ),
            Escape::Style {
                reserved,
                path,
                cookie,
                protected,
            } => {
                let blocked = if path {
                    b"/?#[]".contains(&b)
                } else if cookie {
                    b";,".contains(&b)
                } else {
                    b"#[]&=+'".contains(&b)
                };
                (
                    b.is_ascii_alphanumeric()
                        || b"-._~".contains(&b)
                        || reserved
                            && b":/?#[]@!$&'()*+,;=".contains(&b)
                            && !blocked
                            && !protected.contains(&b),
                    false,
                    reserved,
                )
            }
            Escape::Literal => unreachable!(),
        };
        if triples
            && b == b'%'
            && bytes.get(i + 1).is_some_and(u8::is_ascii_hexdigit)
            && bytes.get(i + 2).is_some_and(u8::is_ascii_hexdigit)
        {
            buf[len..len + 3].copy_from_slice(&bytes[i..i + 3]);
            len += 3;
            i += 3;
        } else if plain || space {
            buf[len] = if space { b'+' } else { b };
            len += 1;
            i += 1;
        } else {
            buf[len] = b'%';
            buf[len + 1] = HEX[(b >> 4) as usize];
            buf[len + 2] = HEX[(b & 15) as usize];
            len += 3;
            i += 1;
        }
    }
    if len != 0 {
        put(&buf[..len])?;
    }
    Ok(())
}

/// A styled number is its exact decimal value. Check the expanded length before
/// allocating zeros for an exponent supplied by the caller.
pub(crate) fn decimal(v: &Value, limit: usize) -> Result<Option<String>, Diagnostic> {
    if v.kind() != ValueKind::Number {
        return Ok(None);
    }
    let raw = v.raw();
    if !raw
        .as_bytes()
        .iter()
        .any(|b| matches!(b, b'.' | b'e' | b'E'))
        && raw != "-0"
    {
        return Ok(None);
    }
    let magnitude = raw.trim_start_matches('-');
    let (coef, exp) = magnitude.split_once(['e', 'E']).unwrap_or((magnitude, "0"));
    let digits = coef.replace('.', "");
    let significand = digits.trim_start_matches('0').trim_end_matches('0');
    if significand.is_empty() {
        return Ok(Some("0".into()));
    }
    let too_long = || {
        v.locate(Diagnostic::limited(
            crate::diagnostics::LimitKind::InputBytes,
            limit,
            limit.saturating_add(1),
        ))
    };
    let exp = exp.parse::<i64>().map_err(|_| too_long())?;
    let point = (coef.find('.').unwrap_or(coef.len()) as i64)
        .checked_sub((digits.len() - digits.trim_start_matches('0').len()) as i64)
        .and_then(|n| n.checked_add(exp))
        .ok_or_else(too_long)?;
    let len = significand.len();
    let sign = usize::from(raw.starts_with('-'));
    let size = if point <= 0 {
        len.saturating_add(2)
            .saturating_add(usize::try_from(point.unsigned_abs()).unwrap_or(usize::MAX))
    } else {
        len.max(usize::try_from(point).unwrap_or(usize::MAX))
            .saturating_add(usize::from((point as u64) < len as u64))
    }
    .saturating_add(sign);
    if size > limit {
        return Err(v.locate(Diagnostic::limited(
            crate::diagnostics::LimitKind::InputBytes,
            limit,
            size,
        )));
    }
    let mut out = String::with_capacity(size);
    if sign != 0 {
        out.push('-');
    }
    if point <= 0 {
        out.push_str("0.");
        out.extend(std::iter::repeat_n('0', point.unsigned_abs() as usize));
        out.push_str(significand);
    } else if (point as usize) < len {
        let (left, right) = significand.split_at(point as usize);
        out.push_str(left);
        out.push('.');
        out.push_str(right);
    } else {
        out.push_str(significand);
        out.extend(std::iter::repeat_n('0', point as usize - len));
    }
    Ok(Some(out))
}
