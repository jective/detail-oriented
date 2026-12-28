//! Output naming template parser, validator and renderer.
//!
//! Grammar (deliberately tiny — this is a file name, not a scripting language):
//!
//! ```text
//! template  := ( literal | token )*
//! token     := "{" name [ ":" argument ] "}"
//! name      := "name" | "ext" | "format" | "index" | "width" | "height"
//!            | "date" | "counter" | "quality" | "parent"
//! literal   := any character except "{" and "}" ; "{{" and "}}" are escapes
//! ```
//!
//! Only `date` and `counter` take an argument (`{date:%Y-%m-%d}`, `{counter:4}`).
//!
//! Path separators are **not** allowed in a template. Writing into subdirectories is the
//! job of `OutputLocation::Folder { preserve_hierarchy }`, which mirrors the source tree;
//! letting a template invent directories would make preflight's collision and
//! authorisation analysis depend on rendered values.

use crate::{has_trailing_dot_or_space, invalid_name_char, is_reserved_name, MAX_COMPONENT_LEN};
use chrono::{DateTime, Local};
use do_types::error::{DoError, ErrorCode};
use do_types::output::NamingTemplate;
use std::fmt;

/// A template token.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Token {
    /// Source file stem (no extension).
    Name,
    /// Destination extension without a dot (same value as `{format}`'s default extension).
    Ext,
    /// Destination format serde name (`jpeg`, `png`, `avif`, …).
    Format,
    /// Frame/page index for `MultiImagePolicy::SeparateFiles` (0-based, as supplied).
    Index,
    /// Planned output width in pixels.
    Width,
    /// Planned output height in pixels.
    Height,
    /// Local date/time with a `chrono` strftime format string.
    Date(String),
    /// Batch-wide counter, zero-padded to `width` digits.
    Counter(usize),
    /// Primary quality parameter rendered as text (`82`, `d0.8`, `lossless`).
    Quality,
    /// Name of the source's parent directory.
    Parent,
}

impl Token {
    /// Token name as written in a template.
    pub fn key(&self) -> &'static str {
        match self {
            Token::Name => "name",
            Token::Ext => "ext",
            Token::Format => "format",
            Token::Index => "index",
            Token::Width => "width",
            Token::Height => "height",
            Token::Date(_) => "date",
            Token::Counter(_) => "counter",
            Token::Quality => "quality",
            Token::Parent => "parent",
        }
    }
}

/// Every token name accepted by the parser, for UI affordances and documentation.
pub const TOKEN_NAMES: &[&str] = &[
    "name", "ext", "format", "index", "width", "height", "date", "counter", "quality", "parent",
];

/// One piece of a parsed template.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Piece {
    Literal(String),
    Token(Token),
}

/// What is wrong with a template.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum NamingError {
    /// `{` with no matching `}`.
    #[error("unterminated '{{' at byte {0}")]
    Unterminated(usize),
    /// A stray `}`.
    #[error("unexpected '}}' at byte {0} (write '}}}}' for a literal brace)")]
    StrayClose(usize),
    /// Unknown token name.
    #[error("unknown token '{{{0}}}'")]
    UnknownToken(String),
    /// A token that takes no argument was given one.
    #[error("token '{{{0}}}' does not take an argument")]
    UnexpectedArgument(String),
    /// A token that requires an argument was not given one.
    #[error("token '{{{0}}}' requires an argument, e.g. '{{{0}:{1}}}'")]
    MissingArgument(&'static str, &'static str),
    /// `{counter:N}` with a non-numeric or out-of-range width.
    #[error("counter width must be 1–12, got '{0}'")]
    BadCounterWidth(String),
    /// `{date:FMT}` with a format string chrono cannot parse.
    #[error("date format '{0}' is not a valid strftime pattern")]
    BadDateFormat(String),
    /// A character that cannot appear in a file name.
    #[error("character '{0}' cannot appear in a file name")]
    InvalidCharacter(char),
    /// A path separator.
    #[error("path separators are not allowed in a naming template; use the output folder's \"preserve hierarchy\" option instead")]
    PathSeparator,
    /// Renders to nothing.
    #[error("template produces an empty file name")]
    Empty,
    /// Literal template that is a reserved device name.
    #[error("'{0}' is a reserved Windows device name")]
    ReservedName(String),
    /// Ends in a dot or a space.
    #[error("a file name may not end with a dot or a space")]
    TrailingDotOrSpace,
    /// Rendered name too long for a single path component.
    #[error("file name is {0} characters; the limit is {MAX_COMPONENT_LEN}")]
    TooLong(usize),
}

impl From<NamingError> for DoError {
    fn from(e: NamingError) -> Self {
        DoError::new(ErrorCode::PreflightRejected, e.to_string())
            .with_detail("naming template validation")
            .with_suggestion(format!("Available tokens: {}", TOKEN_NAMES.join(", ")))
    }
}

/// A parsed, validated naming template.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Template {
    pieces: Vec<Piece>,
    source: String,
}

impl fmt::Display for Template {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.source)
    }
}

/// Values substituted into a template.
#[derive(Debug, Clone)]
pub struct NameContext {
    /// Source file stem.
    pub source_stem: String,
    /// Source parent directory name (empty at a filesystem root).
    pub source_parent: String,
    /// Destination extension without a dot.
    pub ext: String,
    /// Destination format serde name.
    pub format: String,
    /// Frame/page index.
    pub index: u32,
    /// Planned output width.
    pub width: u32,
    /// Planned output height.
    pub height: u32,
    /// Primary quality parameter as text.
    pub quality: String,
    /// Batch counter for this item.
    pub counter: u64,
    /// Timestamp used by `{date:…}` — passed in so a whole batch shares one instant and
    /// tests are deterministic.
    pub now: DateTime<Local>,
}

impl NameContext {
    /// A context with everything empty/zero and `now` = the current local time. Useful for
    /// validating a template in the settings UI before any file is selected.
    pub fn sample() -> Self {
        Self {
            source_stem: "IMG_0001".into(),
            source_parent: "photos".into(),
            ext: "jpg".into(),
            format: "jpeg".into(),
            index: 0,
            width: 4000,
            height: 3000,
            quality: "82".into(),
            counter: 1,
            now: Local::now(),
        }
    }
}

impl Template {
    /// Parse and validate a template string.
    pub fn parse(input: &str) -> Result<Self, NamingError> {
        let bytes = input.as_bytes();
        let mut pieces: Vec<Piece> = Vec::new();
        let mut literal = String::new();
        let mut i = 0usize;
        while i < bytes.len() {
            match bytes[i] {
                b'{' if bytes.get(i + 1) == Some(&b'{') => {
                    literal.push('{');
                    i += 2;
                }
                b'}' if bytes.get(i + 1) == Some(&b'}') => {
                    literal.push('}');
                    i += 2;
                }
                b'}' => return Err(NamingError::StrayClose(i)),
                b'{' => {
                    let close = input[i + 1..]
                        .find('}')
                        .map(|off| i + 1 + off)
                        .ok_or(NamingError::Unterminated(i))?;
                    if !literal.is_empty() {
                        validate_literal(&literal)?;
                        pieces.push(Piece::Literal(std::mem::take(&mut literal)));
                    }
                    pieces.push(Piece::Token(parse_token(&input[i + 1..close])?));
                    i = close + 1;
                }
                _ => {
                    // Advance by whole characters so multi-byte UTF-8 survives.
                    let ch = input[i..].chars().next().expect("non-empty slice");
                    literal.push(ch);
                    i += ch.len_utf8();
                }
            }
        }
        if !literal.is_empty() {
            validate_literal(&literal)?;
            pieces.push(Piece::Literal(literal));
        }
        if pieces.is_empty() {
            return Err(NamingError::Empty);
        }
        let t = Template {
            pieces,
            source: input.to_string(),
        };
        // A template with no tokens is a constant name: validate it fully now, because
        // rendering can never change it.
        if t.pieces.iter().all(|p| matches!(p, Piece::Literal(_))) {
            let rendered = t.render(&NameContext::sample());
            validate_rendered(&rendered)?;
        }
        Ok(t)
    }

    /// Parse the `do-types` wrapper.
    pub fn from_settings(t: &NamingTemplate) -> Result<Self, NamingError> {
        Self::parse(&t.template)
    }

    /// Tokens used, in order of appearance.
    pub fn tokens(&self) -> impl Iterator<Item = &Token> {
        self.pieces.iter().filter_map(|p| match p {
            Piece::Token(t) => Some(t),
            Piece::Literal(_) => None,
        })
    }

    /// True if the template distinguishes multi-frame outputs (`{index}` present).
    pub fn has_index(&self) -> bool {
        self.tokens().any(|t| matches!(t, Token::Index))
    }

    /// Render without validating (used internally; prefer [`Template::render_checked`]).
    pub fn render(&self, ctx: &NameContext) -> String {
        let mut out = String::new();
        for p in &self.pieces {
            match p {
                Piece::Literal(s) => out.push_str(s),
                Piece::Token(t) => match t {
                    Token::Name => out.push_str(&ctx.source_stem),
                    Token::Ext => out.push_str(&ctx.ext),
                    Token::Format => out.push_str(&ctx.format),
                    Token::Index => out.push_str(&ctx.index.to_string()),
                    Token::Width => out.push_str(&ctx.width.to_string()),
                    Token::Height => out.push_str(&ctx.height.to_string()),
                    Token::Quality => out.push_str(&ctx.quality),
                    Token::Parent => out.push_str(&ctx.source_parent),
                    Token::Counter(w) => {
                        out.push_str(&format!("{:0width$}", ctx.counter, width = *w))
                    }
                    Token::Date(fmt) => {
                        // The format string was validated at parse time.
                        out.push_str(&ctx.now.format(fmt).to_string())
                    }
                },
            }
        }
        out
    }

    /// Render and validate the result as a single path component.
    ///
    /// This is the call site that catches reserved names and invalid characters that came
    /// in through *values* rather than through the template: a file literally called
    /// `nul.png` rendered by `{name}.{ext}`.
    pub fn render_checked(&self, ctx: &NameContext) -> Result<String, NamingError> {
        let rendered = self.render(ctx);
        validate_rendered(&rendered)?;
        Ok(rendered)
    }
}

fn parse_token(body: &str) -> Result<Token, NamingError> {
    let (name, arg) = match body.split_once(':') {
        Some((n, a)) => (n, Some(a)),
        None => (body, None),
    };
    let name_trimmed = name.trim();
    match name_trimmed {
        "date" => {
            let fmt = arg.ok_or(NamingError::MissingArgument("date", "%Y-%m-%d"))?;
            if fmt.is_empty() {
                return Err(NamingError::MissingArgument("date", "%Y-%m-%d"));
            }
            // chrono validates the strftime pattern up front so rendering cannot fail.
            chrono::format::StrftimeItems::new(fmt)
                .parse()
                .map_err(|_| NamingError::BadDateFormat(fmt.to_string()))?;
            Ok(Token::Date(fmt.to_string()))
        }
        "counter" => {
            let w = arg.ok_or(NamingError::MissingArgument("counter", "4"))?;
            let w: usize = w
                .trim()
                .parse()
                .map_err(|_| NamingError::BadCounterWidth(w.to_string()))?;
            if !(1..=12).contains(&w) {
                return Err(NamingError::BadCounterWidth(w.to_string()));
            }
            Ok(Token::Counter(w))
        }
        other => {
            let tok = match other {
                "name" => Token::Name,
                "ext" => Token::Ext,
                "format" => Token::Format,
                "index" => Token::Index,
                "width" => Token::Width,
                "height" => Token::Height,
                "quality" => Token::Quality,
                "parent" => Token::Parent,
                _ => return Err(NamingError::UnknownToken(other.to_string())),
            };
            if arg.is_some() {
                return Err(NamingError::UnexpectedArgument(other.to_string()));
            }
            Ok(tok)
        }
    }
}

fn validate_literal(s: &str) -> Result<(), NamingError> {
    if s.contains('/') || s.contains('\\') {
        return Err(NamingError::PathSeparator);
    }
    if let Some(c) = invalid_name_char(s) {
        return Err(NamingError::InvalidCharacter(c));
    }
    Ok(())
}

/// Validate a fully rendered file name as one path component.
pub fn validate_rendered(name: &str) -> Result<(), NamingError> {
    if name.trim().is_empty() {
        return Err(NamingError::Empty);
    }
    if name.contains('/') || name.contains('\\') {
        return Err(NamingError::PathSeparator);
    }
    if let Some(c) = invalid_name_char(name) {
        return Err(NamingError::InvalidCharacter(c));
    }
    if has_trailing_dot_or_space(name) {
        return Err(NamingError::TrailingDotOrSpace);
    }
    if is_reserved_name(name) {
        return Err(NamingError::ReservedName(name.to_string()));
    }
    if name.chars().count() > MAX_COMPONENT_LEN {
        return Err(NamingError::TooLong(name.chars().count()));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;

    fn ctx() -> NameContext {
        NameContext {
            source_stem: "IMG_0042".into(),
            source_parent: "Holiday".into(),
            ext: "avif".into(),
            format: "avif".into(),
            index: 3,
            width: 1600,
            height: 900,
            quality: "45".into(),
            counter: 7,
            now: Local.with_ymd_and_hms(2026, 9, 7, 13, 45, 0).unwrap(),
        }
    }

    #[test]
    fn default_template_round_trips() {
        let t = Template::parse("{name}.{ext}").unwrap();
        assert_eq!(t.render_checked(&ctx()).unwrap(), "IMG_0042.avif");
        assert_eq!(t.to_string(), "{name}.{ext}");
    }

    #[test]
    fn every_token_renders() {
        let t = Template::parse(
            "{parent}-{name}-{format}-{index}-{width}x{height}-q{quality}-{counter:4}-{date:%Y%m%d}.{ext}",
        )
        .unwrap();
        assert_eq!(
            t.render_checked(&ctx()).unwrap(),
            "Holiday-IMG_0042-avif-3-1600x900-q45-0007-20260907.avif"
        );
        assert_eq!(t.tokens().count(), 10);
        assert!(t.has_index());
    }

    #[test]
    fn escaped_braces_are_literal() {
        let t = Template::parse("{{{name}}}.{ext}").unwrap();
        assert_eq!(t.render_checked(&ctx()).unwrap(), "{IMG_0042}.avif");
    }

    #[test]
    fn parse_errors() {
        assert_eq!(
            Template::parse("{name").unwrap_err(),
            NamingError::Unterminated(0)
        );
        assert_eq!(
            Template::parse("a}b").unwrap_err(),
            NamingError::StrayClose(1)
        );
        assert_eq!(
            Template::parse("{nope}").unwrap_err(),
            NamingError::UnknownToken("nope".into())
        );
        assert_eq!(
            Template::parse("{name:x}").unwrap_err(),
            NamingError::UnexpectedArgument("name".into())
        );
        assert_eq!(
            Template::parse("{counter}").unwrap_err(),
            NamingError::MissingArgument("counter", "4")
        );
        assert_eq!(
            Template::parse("{counter:0}").unwrap_err(),
            NamingError::BadCounterWidth("0".into())
        );
        assert_eq!(
            Template::parse("{counter:abc}").unwrap_err(),
            NamingError::BadCounterWidth("abc".into())
        );
        assert_eq!(
            Template::parse("{date}").unwrap_err(),
            NamingError::MissingArgument("date", "%Y-%m-%d")
        );
        assert_eq!(
            Template::parse("{date:%Q}").unwrap_err(),
            NamingError::BadDateFormat("%Q".into())
        );
        assert_eq!(
            Template::parse("sub/{name}.{ext}").unwrap_err(),
            NamingError::PathSeparator
        );
        assert_eq!(
            Template::parse("a:b{name}").unwrap_err(),
            NamingError::InvalidCharacter(':')
        );
        assert_eq!(Template::parse("").unwrap_err(), NamingError::Empty);
    }

    #[test]
    fn constant_templates_are_validated_at_parse_time() {
        assert_eq!(
            Template::parse("nul.png").unwrap_err(),
            NamingError::ReservedName("nul.png".into())
        );
        assert_eq!(
            Template::parse("out.png.").unwrap_err(),
            NamingError::TrailingDotOrSpace
        );
        // A tokenised template that *could* render safely parses fine…
        assert!(Template::parse("{name}.png").is_ok());
    }

    #[test]
    fn rendered_reserved_names_are_caught_at_render_time() {
        let t = Template::parse("{name}.{ext}").unwrap();
        let mut c = ctx();
        c.source_stem = "CON".into();
        assert_eq!(
            t.render_checked(&c).unwrap_err(),
            NamingError::ReservedName("CON.avif".into())
        );

        c.source_stem = "a<b".into();
        assert_eq!(
            t.render_checked(&c).unwrap_err(),
            NamingError::InvalidCharacter('<')
        );

        c.source_stem = "x".repeat(300);
        assert!(matches!(
            t.render_checked(&c).unwrap_err(),
            NamingError::TooLong(_)
        ));
    }

    #[test]
    fn empty_rendered_name_rejected() {
        let t = Template::parse("{name}").unwrap();
        let mut c = ctx();
        c.source_stem = "   ".into();
        assert_eq!(t.render_checked(&c).unwrap_err(), NamingError::Empty);
    }

    #[test]
    fn naming_error_maps_to_preflight_rejected() {
        let e: DoError = NamingError::UnknownToken("zz".into()).into();
        assert_eq!(e.code, ErrorCode::PreflightRejected);
        assert!(e.suggestion.unwrap().contains("counter"));
    }
}
