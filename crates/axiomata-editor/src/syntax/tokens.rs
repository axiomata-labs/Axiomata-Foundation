//! From tree-sitter capture names to the editor's 17 syntax colours (Axiomata-OS `editor/syntax/tokens.ts`, G5). Each
//! is one `--ax-syntax-*` colour every theme defines.
//!
//! Grammars do not agree on names: the official ones say `@string.special`, Markdown's say `@text.title`, older ones
//! `@conditional` or `@field`. A name is tried as a whole, then with its last part dropped (`function.method.call` →
//! `function.method` → `function`), each step against this table; names that mean "no colour" (`@none`, `@spell`,
//! `@embedded`) resolve to `None`.

/// One of the editor's syntax colours.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
#[allow(missing_docs, reason = "each is the colour of the same name")]
pub enum SyntaxToken {
    Keyword,
    String,
    Number,
    Comment,
    Function,
    Type,
    Variable,
    Constant,
    Property,
    Operator,
    Punctuation,
    Tag,
    Attribute,
    Heading,
    Link,
    Emphasis,
    Code,
}

impl SyntaxToken {
    /// Every colour, in the order the themes list them.
    pub const ALL: [Self; 17] = [
        Self::Keyword,
        Self::String,
        Self::Number,
        Self::Comment,
        Self::Function,
        Self::Type,
        Self::Variable,
        Self::Constant,
        Self::Property,
        Self::Operator,
        Self::Punctuation,
        Self::Tag,
        Self::Attribute,
        Self::Heading,
        Self::Link,
        Self::Emphasis,
        Self::Code,
    ];

    /// Its name, as the capture names and the themes' `--ax-syntax-<name>` say it.
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::Keyword => "keyword",
            Self::String => "string",
            Self::Number => "number",
            Self::Comment => "comment",
            Self::Function => "function",
            Self::Type => "type",
            Self::Variable => "variable",
            Self::Constant => "constant",
            Self::Property => "property",
            Self::Operator => "operator",
            Self::Punctuation => "punctuation",
            Self::Tag => "tag",
            Self::Attribute => "attribute",
            Self::Heading => "heading",
            Self::Link => "link",
            Self::Emphasis => "emphasis",
            Self::Code => "code",
        }
    }
}

/// Capture names that are no colour's own name, and what they colour with (`None`: nothing).
const SYNONYMS: [(&str, Option<SyntaxToken>); 43] = [
    // Synonyms across grammar generations.
    ("conditional", Some(SyntaxToken::Keyword)),
    ("repeat", Some(SyntaxToken::Keyword)),
    ("include", Some(SyntaxToken::Keyword)),
    ("import", Some(SyntaxToken::Keyword)),
    ("exception", Some(SyntaxToken::Keyword)),
    ("storageclass", Some(SyntaxToken::Keyword)),
    ("preproc", Some(SyntaxToken::Keyword)),
    ("label", Some(SyntaxToken::Keyword)),
    ("boolean", Some(SyntaxToken::Constant)),
    ("character", Some(SyntaxToken::String)),
    ("escape", Some(SyntaxToken::Constant)),
    ("float", Some(SyntaxToken::Number)),
    ("method", Some(SyntaxToken::Function)),
    ("constructor", Some(SyntaxToken::Type)),
    ("namespace", Some(SyntaxToken::Type)),
    ("module", Some(SyntaxToken::Type)),
    ("field", Some(SyntaxToken::Property)),
    ("parameter", Some(SyntaxToken::Variable)),
    ("delimiter", Some(SyntaxToken::Punctuation)),
    ("variable.member", Some(SyntaxToken::Property)),
    ("variable.parameter", Some(SyntaxToken::Variable)),
    ("variable.builtin", Some(SyntaxToken::Constant)),
    ("string.special.key", Some(SyntaxToken::Property)),
    ("string.escape", Some(SyntaxToken::Constant)),
    ("string.regexp", Some(SyntaxToken::String)),
    ("comment.documentation", Some(SyntaxToken::Comment)),
    // Markdown's text.* and markup.* vocabularies.
    ("text.title", Some(SyntaxToken::Heading)),
    ("markup.heading", Some(SyntaxToken::Heading)),
    ("text.uri", Some(SyntaxToken::Link)),
    ("text.reference", Some(SyntaxToken::Link)),
    ("markup.link", Some(SyntaxToken::Link)),
    ("text.literal", Some(SyntaxToken::Code)),
    ("markup.raw", Some(SyntaxToken::Code)),
    ("text.emphasis", Some(SyntaxToken::Emphasis)),
    ("text.strong", Some(SyntaxToken::Emphasis)),
    ("markup.italic", Some(SyntaxToken::Emphasis)),
    ("markup.strong", Some(SyntaxToken::Emphasis)),
    // Nothing to colour.
    ("none", None),
    ("spell", None),
    ("nospell", None),
    ("embedded", None),
    ("text", None),
    ("", None),
];

/// What the table says about a name it knows.
enum Known {
    /// It paints with this colour.
    Colour(SyntaxToken),
    /// It paints with none.
    Plain,
}

/// What `name` itself says, without dropping parts; `None` when the table does not know it.
fn exactly(name: &str) -> Option<Known> {
    if let Some((_, token)) = SYNONYMS.iter().find(|(known, _)| *known == name) {
        return Some(token.map_or(Known::Plain, Known::Colour));
    }
    SyntaxToken::ALL
        .iter()
        .find(|token| token.name() == name)
        .map(|token| Known::Colour(*token))
}

/// The colour a capture named `capture` paints with, or `None` for none.
#[must_use]
pub fn token_for(capture: &str) -> Option<SyntaxToken> {
    let mut name = capture;
    loop {
        match exactly(name) {
            Some(Known::Colour(token)) => return Some(token),
            Some(Known::Plain) => return None,
            None => name = name.rsplit_once('.')?.0,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn falls_back_from_a_specific_capture_to_its_family() {
        assert_eq!(
            token_for("function.method.call"),
            Some(SyntaxToken::Function)
        );
        assert_eq!(token_for("keyword.return"), Some(SyntaxToken::Keyword));
        assert_eq!(
            token_for("punctuation.bracket"),
            Some(SyntaxToken::Punctuation)
        );
        assert_eq!(token_for("string.special.key"), Some(SyntaxToken::Property));
    }

    #[test]
    fn maps_older_and_markdown_vocabularies() {
        assert_eq!(token_for("conditional"), Some(SyntaxToken::Keyword));
        assert_eq!(token_for("field"), Some(SyntaxToken::Property));
        assert_eq!(token_for("text.title"), Some(SyntaxToken::Heading));
        assert_eq!(token_for("text.uri"), Some(SyntaxToken::Link));
        assert_eq!(token_for("text.literal"), Some(SyntaxToken::Code));
        assert_eq!(token_for("markup.italic"), Some(SyntaxToken::Emphasis));
    }

    #[test]
    fn knows_constructor_but_no_other_prototype_names() {
        assert_eq!(token_for("constructor"), Some(SyntaxToken::Type));
        assert_eq!(token_for("toString"), None);
        assert_eq!(token_for("hasOwnProperty.x"), None);
    }

    #[test]
    fn leaves_uncoloured_names_and_unknown_ones_alone() {
        assert_eq!(token_for("none"), None);
        assert_eq!(token_for("spell"), None);
        assert_eq!(token_for("embedded"), None);
        assert_eq!(token_for("frobnicate.special"), None);
        // Dropping parts stops at the first name the table knows, an uncoloured one included.
        assert_eq!(token_for("none.keyword"), None);
    }
}
