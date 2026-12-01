//! What the editor knows about languages, in one place (`docs/plans/rust-core.md` S8, P12): the line comment ⌘/ puts in
//! front of a line (Axiomata-OS `editor/commands.ts` `commentPrefixFor`), which language a file is in
//! (`detect_language`, from `editor/syntax/languages.ts`) and the id a language server knows it by
//! (`lsp_language_id`, from `editor/lsp/languages.ts`), and the grammar and query files each language is coloured
//! with, and the names a code fence calls it by (`language_for_name`) (`rust-core.md` Y9).

/// Line-comment prefixes by file extension (lower case).
const LINE_COMMENTS: [(&str, &str); 27] = [
    ("rs", "//"),
    ("ts", "//"),
    ("tsx", "//"),
    ("js", "//"),
    ("jsx", "//"),
    ("mjs", "//"),
    ("cjs", "//"),
    ("svelte", "//"),
    ("c", "//"),
    ("h", "//"),
    ("cpp", "//"),
    ("hpp", "//"),
    ("java", "//"),
    ("kt", "//"),
    ("go", "//"),
    ("swift", "//"),
    ("scss", "//"),
    ("py", "#"),
    ("sh", "#"),
    ("zsh", "#"),
    ("bash", "#"),
    ("toml", "#"),
    ("yaml", "#"),
    ("yml", "#"),
    ("rb", "#"),
    ("sql", "--"),
    ("lua", "--"),
];

/// The line-comment prefix for a file named `file_name` (`//`, `#`, …), by its extension in any case; `None` when
/// the language has none or is not known.
#[must_use]
pub fn line_comment_for(file_name: &str) -> Option<&'static str> {
    let (_, ext) = file_name.rsplit_once('.')?;
    LINE_COMMENTS
        .iter()
        .find(|(known, _)| known.eq_ignore_ascii_case(ext))
        .map(|(_, prefix)| *prefix)
}

/// Whether a file named `file_name` is Markdown (`.md`, `.markdown`, any case): its headings fold
/// (`rust-core.md` L8).
#[must_use]
pub fn is_markdown(file_name: &str) -> bool {
    file_name.rsplit_once('.').is_some_and(|(_, ext)| {
        ext.eq_ignore_ascii_case("md") || ext.eq_ignore_ascii_case("markdown")
    })
}

/// Languages by file extension (lower case), as the editor's grammars name them (Axiomata-OS
/// `editor/syntax/languages.ts`).
const EXTENSIONS: [(&str, &str); 37] = [
    ("rs", "rust"),
    ("js", "javascript"),
    ("mjs", "javascript"),
    ("cjs", "javascript"),
    ("jsx", "javascript"),
    ("ts", "typescript"),
    ("mts", "typescript"),
    ("cts", "typescript"),
    ("tsx", "tsx"),
    ("json", "json"),
    ("jsonc", "json"),
    ("css", "css"),
    ("html", "html"),
    ("htm", "html"),
    ("py", "python"),
    ("pyi", "python"),
    ("sh", "bash"),
    ("bash", "bash"),
    ("zsh", "bash"),
    ("md", "markdown"),
    ("markdown", "markdown"),
    ("toml", "toml"),
    ("yaml", "yaml"),
    ("yml", "yaml"),
    ("lua", "lua"),
    ("svelte", "svelte"),
    ("swift", "swift"),
    ("sql", "sql"),
    ("c", "c"),
    ("h", "c"),
    ("cc", "cpp"),
    ("cpp", "cpp"),
    ("cxx", "cpp"),
    ("hh", "cpp"),
    ("hpp", "cpp"),
    ("hxx", "cpp"),
    ("c++", "cpp"),
];

/// Whole file names that say more than their extension.
const FILE_NAMES: [(&str, &str); 6] = [
    ("Cargo.lock", "toml"),
    (".zshrc", "bash"),
    (".zprofile", "bash"),
    (".bashrc", "bash"),
    (".bash_profile", "bash"),
    (".profile", "bash"),
];

/// Interpreters named on a `#!` line.
const SHEBANGS: [(&str, &str); 7] = [
    ("sh", "bash"),
    ("bash", "bash"),
    ("zsh", "bash"),
    ("python", "python"),
    ("python3", "python"),
    ("node", "javascript"),
    ("lua", "lua"),
];

/// The language of a file (`rust-core.md` P12): its whole name, then its extension, then — for a file without one —
/// the interpreter on a `#!` first line. `None` means plain text.
#[must_use]
pub fn detect_language(file_name: &str, first_line: &str) -> Option<&'static str> {
    let base = file_name.rsplit('/').next().unwrap_or(file_name);
    if let Some((_, language)) = FILE_NAMES.iter().find(|(name, _)| *name == base) {
        return Some(language);
    }
    if let Some(dot) = base.rfind('.')
        && dot > 0
        && let Some((_, language)) = EXTENSIONS
            .iter()
            .find(|(ext, _)| ext.eq_ignore_ascii_case(&base[dot + 1..]))
    {
        return Some(language);
    }
    let rest = first_line.strip_prefix("#!")?;
    let mut words = rest.split_whitespace();
    let program = words.next()?;
    // `#!/usr/bin/env python3` names the interpreter after `env`.
    let program = if program.ends_with("/env") {
        words.next()?
    } else {
        program
    };
    let name = program.rsplit('/').next().unwrap_or(program);
    SHEBANGS
        .iter()
        .find(|(interpreter, _)| *interpreter == name)
        .map(|(_, language)| *language)
}

/// The protocol's language ids where they differ from the editor's names — VS Code's spellings, which every server
/// expects; every other language a server speaks keeps its name.
const LSP_IDS: [(&str, &str); 16] = [
    ("rust", "rust"),
    ("python", "python"),
    ("typescript", "typescript"),
    ("tsx", "typescriptreact"),
    ("javascript", "javascript"),
    ("svelte", "svelte"),
    ("css", "css"),
    ("html", "html"),
    ("json", "json"),
    ("bash", "shellscript"),
    ("lua", "lua"),
    ("swift", "swift"),
    ("toml", "toml"),
    ("yaml", "yaml"),
    ("markdown", "markdown"),
    ("sql", "sql"),
];

/// The language server protocol's id for an editor language (`textDocument/didOpen` names one), or `None` when no
/// server speaks it.
#[must_use]
pub fn lsp_language_id(language: &str) -> Option<&'static str> {
    LSP_IDS
        .iter()
        .find(|(name, _)| *name == language)
        .map(|(_, id)| *id)
}

/// A query file built into the editor: its path under `queries/` (for a test's message) and its text.
pub(crate) type QueryFile = (&'static str, &'static str);

/// A query file under `queries/`, built in.
macro_rules! query {
    ($path:literal) => {
        ($path, include_str!(concat!("../queries/", $path)))
    };
}

/// A language the editor colours (`rust-core.md` Y2, Y3, Y9): its grammar, the query files that make up its
/// highlighting and the one naming the languages it embeds.
///
/// The query files are the ones the editor in Axiomata-OS fetches (`public/grammars/`), from each grammar's own
/// repository. Some are written as additions to another: TypeScript's queries only add to JavaScript's, and Svelte's
/// start with `; inherits: html` (its injections with `; inherits: html_tags`), a convention tree-sitter itself does
/// not follow. So a language lists every file it needs, base first.
pub(crate) struct LanguageSpec {
    /// The editor's name for it.
    pub(crate) id: &'static str,
    /// Its grammar, built into the program from C.
    pub(crate) grammar: fn() -> tree_sitter::Language,
    /// Highlight query files, in order.
    pub(crate) highlights: &'static [QueryFile],
    /// Injection query files, base first, if the language embeds others.
    pub(crate) injections: &'static [QueryFile],
}

/// Every language the editor colours.
pub(crate) const LANGUAGES: [LanguageSpec; 19] = [
    LanguageSpec {
        id: "rust",
        grammar: || tree_sitter_rust::LANGUAGE.into(),
        highlights: &[query!("rust/highlights.scm")],
        injections: &[query!("rust/injections.scm")],
    },
    LanguageSpec {
        id: "javascript",
        grammar: || tree_sitter_javascript::LANGUAGE.into(),
        highlights: &[
            query!("javascript/highlights.scm"),
            query!("javascript/highlights-jsx.scm"),
        ],
        injections: &[],
    },
    LanguageSpec {
        id: "typescript",
        grammar: || tree_sitter_typescript::LANGUAGE_TYPESCRIPT.into(),
        highlights: &[
            query!("javascript/highlights.scm"),
            query!("typescript/highlights.scm"),
        ],
        injections: &[],
    },
    LanguageSpec {
        id: "tsx",
        grammar: || tree_sitter_typescript::LANGUAGE_TSX.into(),
        highlights: &[
            query!("javascript/highlights.scm"),
            query!("javascript/highlights-jsx.scm"),
            query!("typescript/highlights.scm"),
        ],
        injections: &[],
    },
    LanguageSpec {
        id: "json",
        grammar: || tree_sitter_json::LANGUAGE.into(),
        highlights: &[query!("json/highlights.scm")],
        injections: &[],
    },
    LanguageSpec {
        id: "css",
        grammar: || tree_sitter_css::LANGUAGE.into(),
        highlights: &[query!("css/highlights.scm")],
        injections: &[],
    },
    LanguageSpec {
        id: "html",
        grammar: || tree_sitter_html::LANGUAGE.into(),
        highlights: &[query!("html/highlights.scm")],
        injections: &[query!("html/injections.scm")],
    },
    LanguageSpec {
        id: "python",
        grammar: || tree_sitter_python::LANGUAGE.into(),
        highlights: &[query!("python/highlights.scm")],
        injections: &[],
    },
    LanguageSpec {
        id: "bash",
        grammar: || tree_sitter_bash::LANGUAGE.into(),
        highlights: &[query!("bash/highlights.scm")],
        injections: &[],
    },
    LanguageSpec {
        id: "markdown",
        grammar: || tree_sitter_md::LANGUAGE.into(),
        highlights: &[query!("markdown/highlights.scm")],
        injections: &[query!("markdown/injections.scm")],
    },
    LanguageSpec {
        id: "markdown_inline",
        grammar: || tree_sitter_md::INLINE_LANGUAGE.into(),
        highlights: &[query!("markdown_inline/highlights.scm")],
        injections: &[query!("markdown_inline/injections.scm")],
    },
    LanguageSpec {
        id: "toml",
        grammar: || tree_sitter_toml_ng::LANGUAGE.into(),
        highlights: &[query!("toml/highlights.scm")],
        injections: &[],
    },
    LanguageSpec {
        id: "yaml",
        grammar: || tree_sitter_yaml::LANGUAGE.into(),
        highlights: &[query!("yaml/highlights.scm")],
        injections: &[],
    },
    LanguageSpec {
        id: "lua",
        grammar: || tree_sitter_lua::LANGUAGE.into(),
        highlights: &[query!("lua/highlights.scm")],
        injections: &[],
    },
    LanguageSpec {
        id: "svelte",
        grammar: || tree_sitter_svelte_ng::LANGUAGE.into(),
        highlights: &[
            query!("html/highlights.scm"),
            query!("svelte/highlights.scm"),
        ],
        injections: &[
            query!("html/injections.scm"),
            query!("svelte/injections.scm"),
        ],
    },
    LanguageSpec {
        id: "c",
        grammar: || tree_sitter_c::LANGUAGE.into(),
        highlights: &[query!("c/highlights.scm")],
        injections: &[],
    },
    LanguageSpec {
        id: "cpp",
        grammar: || tree_sitter_cpp::LANGUAGE.into(),
        highlights: &[query!("c/highlights.scm"), query!("cpp/highlights.scm")],
        injections: &[query!("cpp/injections.scm")],
    },
    LanguageSpec {
        id: "swift",
        grammar: || tree_sitter_swift::LANGUAGE.into(),
        highlights: &[query!("swift/highlights.scm")],
        injections: &[],
    },
    LanguageSpec {
        id: "sql",
        grammar: || tree_sitter_sequel::LANGUAGE.into(),
        highlights: &[query!("sql/highlights.scm")],
        injections: &[],
    },
];

/// The languages the editor colours: the names [`detect_language`] gives, and `markdown_inline`, which only
/// Markdown embeds.
pub fn grammar_languages() -> impl Iterator<Item = &'static str> {
    LANGUAGES.iter().map(|spec| spec.id)
}

/// Where `id` sits in [`LANGUAGES`].
pub(crate) fn spec_index(id: &str) -> Option<usize> {
    LANGUAGES.iter().position(|spec| spec.id == id)
}

/// Names a code fence or an injection uses, beyond the languages' own.
const ALIASES: [(&str, &str); 18] = [
    ("rs", "rust"),
    ("js", "javascript"),
    ("jsx", "javascript"),
    ("ts", "typescript"),
    ("py", "python"),
    ("sh", "bash"),
    ("shell", "bash"),
    ("zsh", "bash"),
    ("console", "bash"),
    ("md", "markdown"),
    ("yml", "yaml"),
    ("jsonc", "json"),
    ("scss", "css"),
    ("c++", "cpp"),
    ("cxx", "cpp"),
    ("cc", "cpp"),
    ("hpp", "cpp"),
    ("h", "c"),
];

/// The language a code fence's info string or an injection names (`rs`, ` TS `, `shell` …), in any case and with
/// spaces around; `None` when the editor has no grammar for it.
#[must_use]
pub fn language_for_name(name: &str) -> Option<&'static str> {
    let key = name.trim().to_ascii_lowercase();
    let id = ALIASES
        .iter()
        .find(|(alias, _)| *alias == key)
        .map_or(key.as_str(), |(_, id)| id);
    LANGUAGES.get(spec_index(id)?).map(|spec| spec.id)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn knows_markdown_by_its_extension() {
        assert!(is_markdown("notes.md"));
        assert!(is_markdown("README.MARKDOWN"));
        assert!(!is_markdown("notes.mdx"));
        assert!(!is_markdown("md"));
    }

    #[test]
    fn detects_a_language_by_name_then_extension_then_interpreter() {
        assert_eq!(detect_language("src/main.rs", ""), Some("rust"));
        assert_eq!(detect_language("App.TSX", ""), Some("tsx"));
        assert_eq!(detect_language("Cargo.lock", ""), Some("toml"));
        assert_eq!(detect_language("home/.zshrc", ""), Some("bash"));
        assert_eq!(
            detect_language("run", "#!/usr/bin/env python3"),
            Some("python")
        );
        assert_eq!(detect_language("run", "#!/bin/zsh -e"), Some("bash"));
        assert_eq!(detect_language("run", "#!/usr/bin/env"), None);
        assert_eq!(detect_language(".gitignore", ""), None);
        assert_eq!(detect_language("notes.txt", "#!/bin/sh"), Some("bash"));
        assert_eq!(detect_language("Makefile", ""), None);
    }

    #[test]
    fn maps_editor_languages_onto_protocol_ids() {
        assert_eq!(lsp_language_id("tsx"), Some("typescriptreact"));
        assert_eq!(lsp_language_id("bash"), Some("shellscript"));
        assert_eq!(lsp_language_id("markdown_inline"), None);
        assert_eq!(lsp_language_id("c"), None);
    }

    #[test]
    fn picks_the_comment_prefix_by_extension() {
        assert_eq!(line_comment_for("main.rs"), Some("//"));
        assert_eq!(line_comment_for("Cargo.TOML"), Some("#"));
        assert_eq!(line_comment_for("query.sql"), Some("--"));
        assert_eq!(line_comment_for("notes.md"), None);
        assert_eq!(line_comment_for("Makefile"), None);
    }
}
