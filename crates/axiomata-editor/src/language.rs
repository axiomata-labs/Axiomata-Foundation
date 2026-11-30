//! What the editor knows about languages, in one place (`docs/plans/rust-core.md` S8, P12): the line comment ⌘/ puts in
//! front of a line (Axiomata-OS `editor/commands.ts` `commentPrefixFor`), which language a file is in
//! (`detect_language`, from `editor/syntax/languages.ts`) and the id a language server knows it by
//! (`lsp_language_id`, from `editor/lsp/languages.ts`). The grammars and their queries join it with the syntax step.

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
